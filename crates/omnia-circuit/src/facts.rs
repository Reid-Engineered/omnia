//! Compact storage for journal facts (`CD6`, `CK8`, `CB10`).
//!
//! `CK8` preallocates 262,144 fact slots. A [`Fact`] with its strings and keys takes 64 bytes; a
//! [`PackedFact`] takes 20, naming each string and definition hash by its id in [`FactTables`].
//! Equal content always has equal ids, so packed facts compare and cancel without being unpacked.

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

/// One signed fact in 20 bytes. `words` hold the variant's fields; a net key is always in the
/// last two.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PackedFact {
    tag: u8,
    key_tag: u8,
    pub(crate) sign: i8,
    words: [u32; 4],
}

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

/// Shared strings and definition hashes referenced by journal state and packed facts.
///
/// Entries live until [`FactTables::clear`], so ids stay valid for as long as any fact names them.
/// Looking up content that is already present allocates nothing (`CINV6`).
#[derive(Debug, Clone, Default)]
pub(crate) struct FactTables {
    strings: Vec<Arc<str>>,
    string_index: IndexTable,
    /// The two most recently named strings: a re-keying edit alternates between two keys.
    recent: [u32; 2],
    hashes: Vec<[u8; 32]>,
    hash_index: IndexTable,
    findings: Vec<Option<StoredFinding>>,
    finding_free: Vec<u32>,
}

impl FactTables {
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }

    /// Presizes the string table for about `strings` distinct entries.
    pub(crate) fn reserve(&mut self, strings: usize) {
        self.strings.reserve(strings);
        self.string_index = IndexTable::with_capacity(strings);
    }

    fn find_string(&self, hash: u32, text: &str) -> Option<u32> {
        self.string_index
            .find(hash, |id| &*self.strings[id as usize] == text)
    }

    fn push_string(&mut self, hash: u32, text: Arc<str>) -> u32 {
        let id = u32::try_from(self.strings.len()).expect("journal string overflow");
        self.strings.push(text);
        self.string_index.insert_new(hash, id);
        id
    }

    /// The shared `Arc` holding `text`.
    pub(crate) fn intern(&mut self, text: &str) -> Arc<str> {
        let hash = IndexTable::hash_of(text);
        let id = match self.find_string(hash, text) {
            Some(id) => id,
            None => self.push_string(hash, Arc::from(text)),
        };
        Arc::clone(&self.strings[id as usize])
    }

    /// The id of `text`, sharing the caller's `Arc` if the content is new.
    fn id_of(&mut self, text: &Arc<str>) -> u32 {
        for id in self.recent {
            if self
                .strings
                .get(id as usize)
                .is_some_and(|s| Arc::ptr_eq(s, text))
            {
                return id;
            }
        }
        let hash = IndexTable::hash_of(&**text);
        let id = match self.find_string(hash, text) {
            Some(id) => id,
            None => self.push_string(hash, Arc::clone(text)),
        };
        self.recent = [id, self.recent[0]];
        id
    }

    fn hash_id(&mut self, content: [u8; 32]) -> u32 {
        let hash = IndexTable::hash_of(&content);
        if let Some(id) = self
            .hash_index
            .find(hash, |id| self.hashes[id as usize] == content)
        {
            return id;
        }
        let id = u32::try_from(self.hashes.len()).expect("journal hash overflow");
        self.hashes.push(content);
        self.hash_index.insert_new(hash, id);
        id
    }

    fn pack_key(&mut self, key: &CircuitKey, words: &mut [u32; 4]) -> u8 {
        match key {
            CircuitKey::Label(text) => {
                words[2] = self.id_of(text);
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
    fn string(&self, id: u32) -> &Arc<str> {
        &self.strings[id as usize]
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
                words[1] = self.id_of(&text);
                LABEL_TEXT
            }
            Fact::NetName { key, name } => {
                words[1] = self.id_of(&name);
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
                words[2] = self.id_of(&value);
                PART_FIELD
            }
            Fact::PartParam { part, name, raw } => {
                words[0] = part.0;
                words[1] = self.id_of(&name);
                words[2] = self.id_of(&raw);
                PART_PARAM
            }
            Fact::PartDef {
                part,
                source_id,
                content_hash,
            } => {
                words[0] = part.0;
                words[1] = self.id_of(&source_id);
                words[2] = content_hash.map_or(NO_HASH, |h| self.hash_id(h));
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

    /// Frees any out-of-line storage of an evicted fact.
    pub(crate) fn release(&mut self, packed: &PackedFact) {
        if packed.tag == FINDING && self.findings[packed.words[0] as usize].take().is_some() {
            self.finding_free.push(packed.words[0]);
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
        }
    }
}
