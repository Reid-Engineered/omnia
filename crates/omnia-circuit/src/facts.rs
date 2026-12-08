//! Compact storage for journal facts (`CD6`, `CK8`, `CB10`).
//!
//! `CK8` preallocates 262,144 fact slots. A [`Fact`] with its strings and keys takes 64 bytes; a
//! [`PackedFact`] takes 20, naming each string and definition hash by its id in [`FactTables`].
//! Packed facts compare by content without being unpacked, so they sort and cancel exactly as
//! facts do. Each table entry counts the ring slots naming it, so a payload leaves with the
//! history that referred to it.

use std::{cmp::Ordering, sync::Arc};

use omnia_doc::{LabelId, PartId, WireId};

use crate::{
    graph::NetKind,
    intern::IndexTable,
    journal::{Fact, PartFieldKind, SignedFact, net_kind_rank},
    keys::CircuitKey,
};

/// Variant tags, in [`Fact`] sort order.
const PIN_ON_NET: u8 = 0;
const LABEL_ON_NET: u8 = 1;
const LABEL_TEXT: u8 = 2;
const NET_NAME: u8 = 3;
const NET_KIND: u8 = 4;
const PART_FIELD: u8 = 5;
const PART_PARAM: u8 = 6;
const PART_DEF: u8 = 7;
const FINDING: u8 = 8;

/// Key tags, in [`CircuitKey`] sort order.
const KEY_LABEL: u8 = 0;
const KEY_PIN: u8 = 1;
const KEY_WIRE: u8 = 2;

const NO_HASH: u32 = u32::MAX;

/// Use-count flag of a string interned to be shared by current state. It stays until
/// [`FactTables::clear`], so that a value returning to current state finds it without allocating.
const PINNED: u32 = 1 << 31;

/// One signed fact in 20 bytes. `words` hold the variant's fields; a net key is always in the
/// last two.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PackedFact {
    tag: u8,
    key_tag: u8,
    pub(crate) sign: i8,
    words: [u32; 4],
}

/// Compact key copy inside [`PackedFact`] before unpacking to [`CircuitKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PackedKey {
    pub(crate) key_tag: u8,
    pub(crate) a: u32,
    pub(crate) b: u32,
}

/// Borrowed net key reference shared across [`PackedFact`] and [`Fact`].
#[derive(Debug, Clone, Copy)]
pub(crate) enum FactKeyRef<'a> {
    Label(&'a Arc<str>),
    Pin { part: PartId, pin: u32 },
    Wire(WireId),
}

impl FactKeyRef<'_> {
    #[inline]
    pub(crate) fn cmp_circuit_key(self, other: &CircuitKey) -> Ordering {
        match (self, other) {
            (Self::Label(a), CircuitKey::Label(b)) => a.as_bytes().cmp(b.as_bytes()),
            (Self::Label(_), _) => Ordering::Less,
            (_, CircuitKey::Label(_)) => Ordering::Greater,
            (
                Self::Pin {
                    part: pa,
                    pin: pa_idx,
                },
                CircuitKey::Pin {
                    part: pb,
                    pin: pb_idx,
                },
            ) => (pa.0, pa_idx).cmp(&(pb.0, *pb_idx)),
            (Self::Pin { .. }, CircuitKey::Wire(_)) => Ordering::Less,
            (Self::Wire(_), CircuitKey::Pin { .. }) => Ordering::Greater,
            (Self::Wire(a), CircuitKey::Wire(b)) => a.0.cmp(&b.0),
        }
    }

    #[inline]
    pub(crate) fn eq_circuit_key(self, other: &CircuitKey) -> bool {
        self.cmp_circuit_key(other) == Ordering::Equal
    }

    #[inline]
    pub(crate) fn to_circuit_key(self) -> CircuitKey {
        match self {
            Self::Label(s) => CircuitKey::Label(Arc::clone(s)),
            Self::Pin { part, pin } => CircuitKey::Pin { part, pin },
            Self::Wire(wire) => CircuitKey::Wire(wire),
        }
    }
}

/// Zero-allocation borrowed view of one [`PackedFact`] or [`Fact`].
pub(crate) enum FactRef<'a> {
    PinOnNet {
        part: PartId,
        pin: u32,
        key: FactKeyRef<'a>,
    },
    LabelOnNet {
        label: LabelId,
        key: FactKeyRef<'a>,
    },
    LabelText {
        label: LabelId,
        text: &'a Arc<str>,
    },
    NetName {
        key: FactKeyRef<'a>,
        name: &'a Arc<str>,
    },
    NetKind {
        key: FactKeyRef<'a>,
        kind: NetKind,
    },
    PartField {
        part: PartId,
        field: PartFieldKind,
        value: &'a Arc<str>,
    },
    PartParam {
        part: PartId,
        name: &'a Arc<str>,
        raw: &'a Arc<str>,
    },
    PartDef {
        part: PartId,
        source_id: &'a Arc<str>,
        content_hash: Option<[u8; 32]>,
    },
    Finding {
        id: &'a Arc<str>,
        handles: &'a [Arc<str>],
    },
}

#[inline]
fn circuit_key_ref(k: &CircuitKey) -> FactKeyRef<'_> {
    match k {
        CircuitKey::Label(s) => FactKeyRef::Label(s),
        CircuitKey::Pin { part, pin } => FactKeyRef::Pin {
            part: *part,
            pin: *pin,
        },
        CircuitKey::Wire(wire) => FactKeyRef::Wire(*wire),
    }
}

impl Fact {
    pub(crate) fn as_ref(&self) -> FactRef<'_> {
        match self {
            Self::PinOnNet { part, pin, key } => FactRef::PinOnNet {
                part: *part,
                pin: *pin,
                key: circuit_key_ref(key),
            },
            Self::LabelOnNet { label, key } => FactRef::LabelOnNet {
                label: *label,
                key: circuit_key_ref(key),
            },
            Self::LabelText { label, text } => FactRef::LabelText {
                label: *label,
                text,
            },
            Self::NetName { key, name } => FactRef::NetName {
                key: circuit_key_ref(key),
                name,
            },
            Self::NetKind { key, kind } => FactRef::NetKind {
                key: circuit_key_ref(key),
                kind: *kind,
            },
            Self::PartField { part, field, value } => FactRef::PartField {
                part: *part,
                field: *field,
                value,
            },
            Self::PartParam { part, name, raw } => FactRef::PartParam {
                part: *part,
                name,
                raw,
            },
            Self::PartDef {
                part,
                source_id,
                content_hash,
            } => FactRef::PartDef {
                part: *part,
                source_id,
                content_hash: *content_hash,
            },
            Self::Finding { id, handles } => FactRef::Finding { id, handles },
        }
    }
}

/// Content of an unused ring slot.
impl PackedFact {
    /// Content of an unused ring slot.
    pub(crate) const VACANT: Self = Self {
        tag: PIN_ON_NET,
        key_tag: KEY_WIRE,
        sign: 0,
        words: [0; 4],
    };
}

/// A [`Fact::Finding`] kept out of line: its handle list does not fit a slot.
#[derive(Debug, Clone)]
struct StoredFinding {
    id: Arc<str>,
    handles: Vec<Arc<str>>,
}

/// Which of the two string namespaces an entry belongs to. Equal text may be held once in each;
/// neither ever resolves to, or changes, an entry of the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    /// Shared with current state through [`FactTables::intern`] and kept until
    /// [`FactTables::clear`]: designators, values, generated net names, parameter text, definition
    /// source ids and pin numbers.
    Pinned,
    /// Kept only while a ring slot names it: label texts, label keys, label-net names and
    /// parameter names, all of whose callers already own an `Arc`.
    Ring,
}

/// Shared strings and definition hashes referenced by journal state and packed facts.
///
/// Strings live in the two namespaces of [`Held`], so a label payload leaves with its history even
/// while a value or designator of the same text stays pinned. A fact whose field is normally
/// pinned uses the pinned entry when there is one and otherwise a ring entry; it never pins.
/// Definition hashes are held only for ring slots; current state stores them inline. Freed entries
/// are reused through free lists sized with their tables, so releasing never allocates, and
/// neither does naming content that is present or re-entering a freed entry with the caller's
/// `Arc` (`CINV6`).
#[derive(Debug, Clone, Default)]
pub(crate) struct FactTables {
    strings: Vec<Option<Arc<str>>>,
    /// Ring slots naming each string, plus [`PINNED`].
    string_uses: Vec<u32>,
    string_free: Vec<u32>,
    string_index: IndexTable,
    /// The two most recently named strings: a re-keying edit alternates between two keys.
    recent: [u32; 2],
    hashes: Vec<[u8; 32]>,
    /// Ring slots naming each definition hash.
    hash_uses: Vec<u32>,
    hash_free: Vec<u32>,
    hash_index: IndexTable,
    findings: Vec<Option<StoredFinding>>,
    finding_free: Vec<u32>,
}

/// Grows `free` so that it can hold every one of `entries` ids without allocating.
fn cover(free: &mut Vec<u32>, entries: usize) {
    free.reserve(entries.saturating_sub(free.len()));
}

impl FactTables {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Presizes the string table for about `strings` distinct entries.
    pub(crate) fn reserve(&mut self, strings: usize) {
        self.strings.reserve(strings);
        self.string_uses.reserve(strings);
        cover(&mut self.string_free, strings);
        self.string_index = IndexTable::with_capacity(strings);
    }

    fn held(&self, id: u32) -> Held {
        if self.string_uses[id as usize] & PINNED == 0 {
            Held::Ring
        } else {
            Held::Pinned
        }
    }

    fn find_string(&self, hash: u32, text: &str, held: Held) -> Option<u32> {
        self.string_index.find(hash, |id| {
            self.held(id) == held && self.strings[id as usize].as_deref() == Some(text)
        })
    }

    fn add_string(&mut self, hash: u32, text: Arc<str>, held: Held) -> u32 {
        let id = if let Some(id) = self.string_free.pop() {
            self.strings[id as usize] = Some(text);
            id
        } else {
            let id = u32::try_from(self.strings.len()).expect("journal string overflow");
            self.strings.push(Some(text));
            self.string_uses.push(0);
            cover(&mut self.string_free, self.strings.len());
            id
        };
        self.string_uses[id as usize] = match held {
            Held::Pinned => PINNED,
            Held::Ring => 0,
        };
        self.string_index.insert_new(hash, id);
        id
    }

    /// The shared `Arc` holding `text`, pinned for current state. A new entry copies the text, so
    /// it never keeps a caller's label payload alive.
    pub(crate) fn intern(&mut self, text: &str) -> Arc<str> {
        let hash = IndexTable::hash_of(text);
        let id = match self.find_string(hash, text, Held::Pinned) {
            Some(id) => id,
            None => self.add_string(hash, Arc::from(text), Held::Pinned),
        };
        Arc::clone(self.string(id))
    }

    /// The id of `text` in namespace `held` for one more ring slot. A pinned field whose text is
    /// not interned falls back to a ring entry, which shares the caller's `Arc`.
    fn name_string(&mut self, text: &Arc<str>, held: Held) -> u32 {
        let recent = self.recent.into_iter().find(|&id| {
            self.strings
                .get(id as usize)
                .and_then(Option::as_ref)
                .is_some_and(|s| Arc::ptr_eq(s, text))
                && self.held(id) == held
        });
        let id = if let Some(id) = recent {
            id
        } else {
            let hash = IndexTable::hash_of(&**text);
            let pinned = (held == Held::Pinned)
                .then(|| self.find_string(hash, text, Held::Pinned))
                .flatten();
            let id = match pinned.or_else(|| self.find_string(hash, text, Held::Ring)) {
                Some(id) => id,
                None => self.add_string(hash, Arc::clone(text), Held::Ring),
            };
            self.recent = [id, self.recent[0]];
            id
        };
        self.string_uses[id as usize] += 1;
        id
    }

    fn release_string(&mut self, id: u32) {
        let uses = &mut self.string_uses[id as usize];
        *uses -= 1;
        if *uses == 0 {
            let text = self.strings[id as usize]
                .take()
                .expect("named string is present");
            self.string_index
                .remove(IndexTable::hash_of(&*text), |stored| stored == id);
            self.string_free.push(id);
        }
    }

    /// The id of definition hash `content` for one more ring slot.
    fn name_hash(&mut self, content: [u8; 32]) -> u32 {
        let hash = IndexTable::hash_of(&content);
        let found = self
            .hash_index
            .find(hash, |id| self.hashes[id as usize] == content);
        let id = if let Some(id) = found {
            id
        } else {
            let id = if let Some(id) = self.hash_free.pop() {
                self.hashes[id as usize] = content;
                id
            } else {
                let id = u32::try_from(self.hashes.len()).expect("journal hash overflow");
                self.hashes.push(content);
                self.hash_uses.push(0);
                cover(&mut self.hash_free, self.hashes.len());
                id
            };
            self.hash_index.insert_new(hash, id);
            id
        };
        self.hash_uses[id as usize] += 1;
        id
    }

    fn release_hash(&mut self, id: u32) {
        let uses = &mut self.hash_uses[id as usize];
        *uses -= 1;
        if *uses == 0 {
            let hash = IndexTable::hash_of(&self.hashes[id as usize]);
            self.hash_index.remove(hash, |stored| stored == id);
            self.hashes[id as usize] = [0; 32];
            self.hash_free.push(id);
        }
    }

    /// Strings currently held, pinned or named by a ring slot.
    #[cfg(test)]
    pub(crate) fn live_strings(&self) -> usize {
        self.strings.iter().flatten().count()
    }

    /// Definition hashes currently named by a ring slot.
    #[cfg(test)]
    pub(crate) fn live_hashes(&self) -> usize {
        self.hash_uses.iter().filter(|&&uses| uses > 0).count()
    }

    /// Entries ever allocated in the string and hash tables.
    #[cfg(test)]
    pub(crate) fn table_slots(&self) -> (usize, usize) {
        (self.strings.len(), self.hashes.len())
    }

    fn pack_key(&mut self, key: &CircuitKey, words: &mut [u32; 4]) -> u8 {
        match key {
            CircuitKey::Label(text) => {
                words[2] = self.name_string(text, Held::Ring);
                KEY_LABEL
            }
            CircuitKey::Pin { part, pin } => {
                words[2] = part.0;
                words[3] = *pin;
                KEY_PIN
            }
            CircuitKey::Wire(wire) => {
                words[2] = wire.0;
                KEY_WIRE
            }
        }
    }

    fn unpack_key(&self, packed: &PackedFact) -> CircuitKey {
        let [_, _, a, b] = packed.words;
        match packed.key_tag {
            KEY_LABEL => CircuitKey::Label(Arc::clone(self.string(a))),
            KEY_PIN => CircuitKey::Pin {
                part: PartId(a),
                pin: b,
            },
            _ => CircuitKey::Wire(WireId(a)),
        }
    }

    #[inline]
    pub(crate) fn key_ref_of<'a>(&'a self, packed: &PackedFact) -> FactKeyRef<'a> {
        let [_, _, a, b] = packed.words;
        match packed.key_tag {
            KEY_LABEL => FactKeyRef::Label(self.string(a)),
            KEY_PIN => FactKeyRef::Pin {
                part: PartId(a),
                pin: b,
            },
            _ => FactKeyRef::Wire(WireId(a)),
        }
    }

    #[inline]
    pub(crate) fn pack_key_of(packed: &PackedFact) -> PackedKey {
        PackedKey {
            key_tag: packed.key_tag,
            a: packed.words[2],
            b: packed.words[3],
        }
    }

    #[inline]
    pub(crate) fn unpack_packed_key(&self, key: PackedKey) -> CircuitKey {
        match key.key_tag {
            KEY_LABEL => CircuitKey::Label(Arc::clone(self.string(key.a))),
            KEY_PIN => CircuitKey::Pin {
                part: PartId(key.a),
                pin: key.b,
            },
            _ => CircuitKey::Wire(WireId(key.a)),
        }
    }

    #[inline]
    pub(crate) fn cmp_packed_key(&self, a: &PackedKey, b: &PackedKey) -> Ordering {
        a.key_tag.cmp(&b.key_tag).then_with(|| {
            if a.key_tag == KEY_LABEL {
                self.cmp_strings(a.a, b.a)
            } else {
                (a.a, a.b).cmp(&(b.a, b.b))
            }
        })
    }

    #[inline]
    pub(crate) fn packed_ref<'a>(&'a self, packed: &PackedFact) -> FactRef<'a> {
        let [a, b, c, _] = packed.words;
        match packed.tag {
            PIN_ON_NET => FactRef::PinOnNet {
                part: PartId(a),
                pin: b,
                key: self.key_ref_of(packed),
            },
            LABEL_ON_NET => FactRef::LabelOnNet {
                label: LabelId(a),
                key: self.key_ref_of(packed),
            },
            LABEL_TEXT => FactRef::LabelText {
                label: LabelId(a),
                text: self.string(b),
            },
            NET_NAME => FactRef::NetName {
                key: self.key_ref_of(packed),
                name: self.string(b),
            },
            NET_KIND => FactRef::NetKind {
                key: self.key_ref_of(packed),
                kind: match a {
                    0 => NetKind::Signal,
                    1 => NetKind::Power,
                    _ => NetKind::Ground,
                },
            },
            PART_FIELD => FactRef::PartField {
                part: PartId(a),
                field: if b == 0 {
                    PartFieldKind::Designator
                } else {
                    PartFieldKind::Value
                },
                value: self.string(c),
            },
            PART_PARAM => FactRef::PartParam {
                part: PartId(a),
                name: self.string(b),
                raw: self.string(c),
            },
            PART_DEF => FactRef::PartDef {
                part: PartId(a),
                source_id: self.string(b),
                content_hash: (c != NO_HASH).then(|| self.hashes[c as usize]),
            },
            _ => {
                let stored = self.finding(packed);
                FactRef::Finding {
                    id: &stored.id,
                    handles: &stored.handles,
                }
            }
        }
    }

    #[inline]
    fn string(&self, id: u32) -> &Arc<str> {
        self.strings[id as usize]
            .as_ref()
            .expect("named string is present")
    }

    pub(crate) fn pack(&mut self, signed: SignedFact) -> PackedFact {
        let mut words = [0u32; 4];
        let mut key_tag = KEY_WIRE;
        let tag = match signed.fact {
            Fact::PinOnNet { part, pin, key } => {
                words[0] = part.0;
                words[1] = pin;
                key_tag = self.pack_key(&key, &mut words);
                PIN_ON_NET
            }
            Fact::LabelOnNet { label, key } => {
                words[0] = label.0;
                key_tag = self.pack_key(&key, &mut words);
                LABEL_ON_NET
            }
            Fact::LabelText { label, text } => {
                words[0] = label.0;
                words[1] = self.name_string(&text, Held::Ring);
                LABEL_TEXT
            }
            Fact::NetName { key, name } => {
                // A label net's name is its label text; other net names are generated.
                let held = match key {
                    CircuitKey::Label(_) => Held::Ring,
                    CircuitKey::Pin { .. } | CircuitKey::Wire(_) => Held::Pinned,
                };
                words[1] = self.name_string(&name, held);
                key_tag = self.pack_key(&key, &mut words);
                NET_NAME
            }
            Fact::NetKind { key, kind } => {
                words[0] = u32::from(net_kind_rank(kind));
                key_tag = self.pack_key(&key, &mut words);
                NET_KIND
            }
            Fact::PartField { part, field, value } => {
                words[0] = part.0;
                words[1] = match field {
                    PartFieldKind::Designator => 0,
                    PartFieldKind::Value => 1,
                };
                words[2] = self.name_string(&value, Held::Pinned);
                PART_FIELD
            }
            Fact::PartParam { part, name, raw } => {
                words[0] = part.0;
                words[1] = self.name_string(&name, Held::Ring);
                words[2] = self.name_string(&raw, Held::Pinned);
                PART_PARAM
            }
            Fact::PartDef {
                part,
                source_id,
                content_hash,
            } => {
                words[0] = part.0;
                words[1] = self.name_string(&source_id, Held::Pinned);
                words[2] = content_hash.map_or(NO_HASH, |h| self.name_hash(h));
                PART_DEF
            }
            Fact::Finding { id, handles } => {
                let stored = Some(StoredFinding { id, handles });
                words[0] = match self.finding_free.pop() {
                    Some(slot) => {
                        self.findings[slot as usize] = stored;
                        slot
                    }
                    None => {
                        self.findings.push(stored);
                        u32::try_from(self.findings.len() - 1).expect("journal finding overflow")
                    }
                };
                FINDING
            }
        };
        PackedFact {
            tag,
            key_tag,
            sign: signed.sign,
            words,
        }
    }

    /// Drops an evicted fact's claim on its strings, definition hash or out-of-line storage.
    /// `packed` must have come from [`FactTables::pack`] and not been released, or be
    /// [`PackedFact::VACANT`].
    pub(crate) fn release(&mut self, packed: &PackedFact) {
        let [a, b, c, _] = packed.words;
        let keyed = matches!(packed.tag, PIN_ON_NET | LABEL_ON_NET | NET_NAME | NET_KIND);
        if keyed && packed.key_tag == KEY_LABEL {
            self.release_string(c);
        }
        match packed.tag {
            LABEL_TEXT | NET_NAME => self.release_string(b),
            PART_FIELD => self.release_string(c),
            PART_PARAM => {
                self.release_string(b);
                self.release_string(c);
            }
            PART_DEF => {
                self.release_string(b);
                if c != NO_HASH {
                    self.release_hash(c);
                }
            }
            FINDING => {
                self.findings[a as usize] = None;
                self.finding_free.push(a);
            }
            _ => {}
        }
    }

    fn finding(&self, packed: &PackedFact) -> &StoredFinding {
        self.findings[packed.words[0] as usize]
            .as_ref()
            .expect("retained finding fact")
    }

    pub(crate) fn unpack(&self, packed: &PackedFact) -> SignedFact {
        let [a, b, c, _] = packed.words;
        let fact = match packed.tag {
            PIN_ON_NET => Fact::PinOnNet {
                part: PartId(a),
                pin: b,
                key: self.unpack_key(packed),
            },
            LABEL_ON_NET => Fact::LabelOnNet {
                label: LabelId(a),
                key: self.unpack_key(packed),
            },
            LABEL_TEXT => Fact::LabelText {
                label: LabelId(a),
                text: Arc::clone(self.string(b)),
            },
            NET_NAME => Fact::NetName {
                key: self.unpack_key(packed),
                name: Arc::clone(self.string(b)),
            },
            NET_KIND => Fact::NetKind {
                key: self.unpack_key(packed),
                kind: match a {
                    0 => NetKind::Signal,
                    1 => NetKind::Power,
                    _ => NetKind::Ground,
                },
            },
            PART_FIELD => Fact::PartField {
                part: PartId(a),
                field: if b == 0 {
                    PartFieldKind::Designator
                } else {
                    PartFieldKind::Value
                },
                value: Arc::clone(self.string(c)),
            },
            PART_PARAM => Fact::PartParam {
                part: PartId(a),
                name: Arc::clone(self.string(b)),
                raw: Arc::clone(self.string(c)),
            },
            PART_DEF => Fact::PartDef {
                part: PartId(a),
                source_id: Arc::clone(self.string(b)),
                content_hash: (c != NO_HASH).then(|| self.hashes[c as usize]),
            },
            _ => {
                let stored = self.finding(packed);
                Fact::Finding {
                    id: Arc::clone(&stored.id),
                    handles: stored.handles.clone(),
                }
            }
        };
        SignedFact {
            fact,
            sign: packed.sign,
        }
    }

    #[inline]
    fn cmp_strings(&self, a: u32, b: u32) -> Ordering {
        if a == b {
            Ordering::Equal
        } else {
            self.string(a).as_bytes().cmp(self.string(b).as_bytes())
        }
    }

    fn cmp_keys(&self, a: &PackedFact, b: &PackedFact) -> Ordering {
        a.key_tag.cmp(&b.key_tag).then_with(|| {
            if a.key_tag == KEY_LABEL {
                self.cmp_strings(a.words[2], b.words[2])
            } else {
                (a.words[2], a.words[3]).cmp(&(b.words[2], b.words[3]))
            }
        })
    }

    /// Orders two packed facts exactly as [`Fact`]'s `Ord` orders their unpacked forms.
    pub(crate) fn cmp(&self, a: &PackedFact, b: &PackedFact) -> Ordering {
        a.tag.cmp(&b.tag).then_with(|| {
            let [a0, a1, a2, _] = a.words;
            let [b0, b1, b2, _] = b.words;
            match a.tag {
                PIN_ON_NET => (a0, a1).cmp(&(b0, b1)).then_with(|| self.cmp_keys(a, b)),
                LABEL_ON_NET => a0.cmp(&b0).then_with(|| self.cmp_keys(a, b)),
                LABEL_TEXT => a0.cmp(&b0).then_with(|| self.cmp_strings(a1, b1)),
                NET_NAME => self.cmp_keys(a, b).then_with(|| self.cmp_strings(a1, b1)),
                NET_KIND => self.cmp_keys(a, b).then_with(|| a0.cmp(&b0)),
                PART_FIELD => (a0, a1)
                    .cmp(&(b0, b1))
                    .then_with(|| self.cmp_strings(a2, b2)),
                PART_PARAM => a0
                    .cmp(&b0)
                    .then_with(|| self.cmp_strings(a1, b1))
                    .then_with(|| self.cmp_strings(a2, b2)),
                PART_DEF => a0
                    .cmp(&b0)
                    .then_with(|| self.cmp_strings(a1, b1))
                    .then_with(|| {
                        let hash = |id: u32| (id != NO_HASH).then(|| self.hashes[id as usize]);
                        hash(a2).cmp(&hash(b2))
                    }),
                _ => {
                    let (x, y) = (self.finding(a), self.finding(b));
                    x.id.as_bytes().cmp(y.id.as_bytes()).then_with(|| {
                        x.handles
                            .iter()
                            .map(|h| h.as_bytes())
                            .cmp(y.handles.iter().map(|h| h.as_bytes()))
                    })
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn text() -> impl Strategy<Value = Arc<str>> {
        prop::sample::select(vec!["", "0", "A", "GND", "VCC", "net 1", "é"]).prop_map(Arc::from)
    }

    fn key() -> impl Strategy<Value = CircuitKey> {
        prop_oneof![
            text().prop_map(CircuitKey::Label),
            (0u32..3, 0u32..3).prop_map(|(part, pin)| CircuitKey::Pin {
                part: PartId(part),
                pin
            }),
            (0u32..3).prop_map(|w| CircuitKey::Wire(WireId(w))),
        ]
    }

    fn kind() -> impl Strategy<Value = NetKind> {
        prop::sample::select(vec![NetKind::Signal, NetKind::Power, NetKind::Ground])
    }

    fn fact() -> impl Strategy<Value = Fact> {
        let field = prop::sample::select(vec![PartFieldKind::Designator, PartFieldKind::Value]);
        let hash = prop::option::of((0u8..3).prop_map(|b| [b; 32]));
        prop_oneof![
            (0u32..3, 0u32..3, key()).prop_map(|(p, pin, key)| Fact::PinOnNet {
                part: PartId(p),
                pin,
                key
            }),
            (0u32..3, key()).prop_map(|(l, key)| Fact::LabelOnNet {
                label: LabelId(l),
                key
            }),
            (0u32..3, text()).prop_map(|(l, text)| Fact::LabelText {
                label: LabelId(l),
                text
            }),
            (key(), text()).prop_map(|(key, name)| Fact::NetName { key, name }),
            (key(), kind()).prop_map(|(key, kind)| Fact::NetKind { key, kind }),
            (0u32..3, field, text()).prop_map(|(p, field, value)| Fact::PartField {
                part: PartId(p),
                field,
                value
            }),
            (0u32..3, text(), text()).prop_map(|(p, name, raw)| Fact::PartParam {
                part: PartId(p),
                name,
                raw
            }),
            (0u32..3, text(), hash).prop_map(|(p, source_id, content_hash)| Fact::PartDef {
                part: PartId(p),
                source_id,
                content_hash
            }),
            (text(), prop::collection::vec(text(), 0..3))
                .prop_map(|(id, handles)| Fact::Finding { id, handles }),
        ]
    }

    #[test]
    fn packed_fact_is_twenty_bytes() {
        assert_eq!(std::mem::size_of::<PackedFact>(), 20);
    }

    /// `CK8`: releasing and packing in any interleaving keeps survivors readable, reuses freed
    /// entries, and keeps what current state pinned.
    #[test]
    fn ck8_released_entries_are_reused_and_pinned_strings_stay() {
        let mut tables = FactTables::default();
        let pinned = tables.intern("kept");
        let label = |text: &str| SignedFact {
            fact: Fact::LabelText {
                label: LabelId(0),
                text: Arc::from(text),
            },
            sign: 1,
        };
        let definition = |hash: u8| SignedFact {
            fact: Fact::PartDef {
                part: PartId(0),
                source_id: Arc::clone(&pinned),
                content_hash: Some([hash; 32]),
            },
            sign: 1,
        };
        let mut previous = [tables.pack(label("kept")), tables.pack(definition(0))];
        for round in 1..200u8 {
            let next = [
                tables.pack(label(&format!("text {round}"))),
                tables.pack(definition(round)),
            ];
            for old in &previous {
                tables.release(old);
            }
            assert_eq!(
                tables.unpack(&next[0]).fact,
                label(&format!("text {round}")).fact
            );
            assert_eq!(tables.unpack(&next[1]).fact, definition(round).fact);
            previous = next;
        }
        for old in &previous {
            tables.release(old);
        }
        tables.release(&PackedFact::VACANT);
        assert_eq!(tables.live_strings(), 1);
        assert_eq!(tables.live_hashes(), 0);
        assert_eq!(tables.table_slots(), (3, 2));
        assert!(Arc::ptr_eq(&tables.intern("kept"), &pinned));
    }

    /// `CK8`: a label payload and pinned text of equal content stay in separate entries, whichever
    /// arrives first, and only the label payload leaves with its facts.
    #[test]
    fn ck8_label_payloads_and_pinned_text_never_share_an_entry() {
        for label_first in [true, false] {
            let mut tables = FactTables::default();
            let payload: Arc<str> = Arc::from("same");
            let label = Fact::LabelText {
                label: LabelId(0),
                text: Arc::clone(&payload),
            };
            let pack_label = |tables: &mut FactTables| {
                tables.pack(SignedFact {
                    fact: label.clone(),
                    sign: 1,
                })
            };
            let early = label_first.then(|| pack_label(&mut tables));
            let pinned = tables.intern("same");
            assert!(!Arc::ptr_eq(&pinned, &payload));
            let value = tables.pack(SignedFact {
                fact: Fact::PartField {
                    part: PartId(0),
                    field: PartFieldKind::Value,
                    value: Arc::clone(&pinned),
                },
                sign: 1,
            });
            let packed = early.unwrap_or_else(|| pack_label(&mut tables));
            let again = pack_label(&mut tables);
            assert_eq!(tables.cmp(&packed, &again), Ordering::Equal);
            assert_eq!(tables.live_strings(), 2);

            tables.release(&packed);
            tables.release(&again);
            tables.release(&value);
            drop(label);
            assert_eq!(tables.live_strings(), 1);
            assert_eq!(Arc::strong_count(&payload), 1);
        }
    }

    proptest! {
        /// `CD6`: packing loses nothing, and packed order equals `Fact` order.
        #[test]
        fn cd6_packed_facts_round_trip_and_keep_fact_order(
            facts in prop::collection::vec(fact(), 1..40),
        ) {
            let mut tables = FactTables::default();
            let packed: Vec<PackedFact> = facts
                .iter()
                .map(|f| tables.pack(SignedFact { fact: f.clone(), sign: -1 }))
                .collect();
            for (f, p) in facts.iter().zip(&packed) {
                let back = tables.unpack(p);
                prop_assert_eq!(&back.fact, f);
                prop_assert_eq!(back.sign, -1);
            }
            for (fa, pa) in facts.iter().zip(&packed) {
                for (fb, pb) in facts.iter().zip(&packed) {
                    prop_assert_eq!(tables.cmp(pa, pb), fa.cmp(fb));
                }
            }
            for p in &packed {
                tables.release(p);
            }
            prop_assert_eq!(tables.live_strings(), 0);
            prop_assert_eq!(tables.live_hashes(), 0);
        }
    }
}
