//! Direct JSON serialization of the unbudgeted whole-sheet `outline` (`CB6`, `CD7`, `CD10`).
//!
//! The general renderer builds an owned row per part so that it can measure, split and elide
//! under a byte budget. With no budget and no element to cut, every row goes out whole, so this
//! serializes borrowed rows straight from the circuit through `serde_json`. The bytes are those
//! of serializing the structured [`RenderedDocument`](crate::RenderedDocument), field for field.

use std::cell::Cell;

use omnia_symbols::SymbolLibrary;
use serde::{Serialize, Serializer, ser::SerializeSeq};

use crate::{
    graph::{Circuit, PartRow, PinRow},
    keys::CircuitKey,
    render::ViewCountsJson,
    view::{STRING_TRUNCATE_THRESHOLD, outline::part_symbol_name},
};

/// A label text this short cannot make a quoted net key reach the truncation threshold, however
/// it escapes.
const LABEL_ALWAYS_WHOLE: usize = STRING_TRUNCATE_THRESHOLD / 8;

/// A short formatted handle held on the stack.
struct Handle {
    bytes: [u8; 40],
    len: usize,
}

impl Handle {
    fn new(prefix: &str) -> Self {
        let mut handle = Self {
            bytes: [0; 40],
            len: 0,
        };
        handle.push(prefix);
        handle
    }

    fn push(&mut self, text: &str) {
        let end = self.len + text.len();
        self.bytes[self.len..end].copy_from_slice(text.as_bytes());
        self.len = end;
    }

    fn push_decimal(&mut self, value: u32) {
        let digits = value.checked_ilog10().map_or(1, |log| log as usize + 1);
        let mut rest = value;
        for at in (self.len..self.len + digits).rev() {
            self.bytes[at] = b'0' + (rest % 10) as u8;
            rest /= 10;
        }
        self.len += digits;
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).expect("handles are ASCII")
    }
}

#[derive(Clone, Copy)]
struct Source<'a> {
    circuit: &'a Circuit,
    symbols: &'a SymbolLibrary,
    /// Set when some string needs the general renderer's truncation.
    needs_truncation: &'a Cell<bool>,
}

impl Source<'_> {
    fn check_whole(&self, text: &str, limit: usize) {
        if text.len() > limit {
            self.needs_truncation.set(true);
        }
    }
}

struct Pin<'a>(Source<'a>, PinRow);

/// Mirrors [`PinNetJson`](crate::PinNetJson) with no text handles.
#[derive(Serialize)]
struct PinRef<'a, K: Serialize> {
    pin: &'a str,
    index: u32,
    net: &'a str,
    net_key: K,
}

/// A label key, written through its `Display` form.
struct LabelKey<'a>(&'a CircuitKey);

impl Serialize for LabelKey<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self.0)
    }
}

impl Serialize for Pin<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Pin(source, row) = *self;
        let circuit = source.circuit;
        let index = circuit.pin_index(row);
        let by_index;
        let pin = match circuit.pin_number(row) {
            Some(number) => number,
            None => {
                let mut handle = Handle::new("#");
                handle.push_decimal(index);
                by_index = handle;
                by_index.as_str()
            }
        };
        let net_row = circuit.pin_net_row(row);
        let net = circuit.net_display_name(net_row);
        match circuit.net_key(net_row) {
            key @ CircuitKey::Label(_) => {
                source.check_whole(net, LABEL_ALWAYS_WHOLE);
                PinRef {
                    pin,
                    index,
                    net,
                    net_key: LabelKey(key),
                }
                .serialize(serializer)
            }
            key => {
                source.check_whole(net, STRING_TRUNCATE_THRESHOLD);
                let handle = match key {
                    CircuitKey::Pin { part, pin } => {
                        let mut handle = Handle::new("net:pin:");
                        handle.push_decimal(part.0);
                        handle.push(".");
                        handle.push_decimal(*pin);
                        handle
                    }
                    CircuitKey::Wire(wire) => {
                        let mut handle = Handle::new("net:wire:");
                        handle.push_decimal(wire.0);
                        handle
                    }
                    CircuitKey::Label(_) => unreachable!("label keys are written above"),
                };
                PinRef {
                    pin,
                    index,
                    net,
                    net_key: handle.as_str(),
                }
                .serialize(serializer)
            }
        }
    }
}

struct Pins<'a>(Source<'a>, PartRow);

impl Serialize for Pins<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Pins(source, row) = *self;
        let pins = source.circuit.part_pin_rows(row);
        let mut seq = serializer.serialize_seq(Some(pins.len()))?;
        for pin in pins {
            seq.serialize_element(&Pin(source, pin))?;
        }
        seq.end()
    }
}

/// Mirrors an unsplit [`PartRowJson`](crate::PartRowJson) with no text handles.
#[derive(Serialize)]
struct PartRef<'a> {
    kind: &'a str,
    id: &'a str,
    designator: &'a str,
    symbol: &'a str,
    value: &'a str,
    pins: Pins<'a>,
}

struct Rows<'a>(Source<'a>, &'a [PartRow]);

impl Serialize for Rows<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Rows(source, order) = *self;
        let circuit = source.circuit;
        let mut seq = serializer.serialize_seq(Some(order.len()))?;
        for &row in order {
            let designator = circuit.part_designator(row);
            let value = circuit.part_value(row);
            source.check_whole(designator, STRING_TRUNCATE_THRESHOLD);
            source.check_whole(value, STRING_TRUNCATE_THRESHOLD);
            let mut id = Handle::new("part:");
            id.push_decimal(circuit.part_id(row).0);
            seq.serialize_element(&PartRef {
                kind: "part",
                id: id.as_str(),
                designator,
                symbol: part_symbol_name(circuit, source.symbols, row),
                value,
                pins: Pins(source, row),
            })?;
        }
        seq.end()
    }
}

/// Mirrors a [`RenderedView`](crate::RenderedView) that has rows and no elision.
#[derive(Serialize)]
struct ViewRef<'a> {
    view: &'a str,
    revision: u64,
    counts: ViewCountsJson,
    rows: Rows<'a>,
}

#[derive(Serialize)]
struct DocumentRef<'a> {
    views: [ViewRef<'a>; 1],
}

/// Writes the whole outline of `order` into `out`. Returns `false`, leaving `out` unusable, if
/// some string is long enough that the general renderer has to truncate it.
pub(crate) fn write_whole_outline_json(
    circuit: &Circuit,
    symbols: &SymbolLibrary,
    order: &[PartRow],
    out: &mut Vec<u8>,
) -> bool {
    out.clear();
    let needs_truncation = Cell::new(false);
    let source = Source {
        circuit,
        symbols,
        needs_truncation: &needs_truncation,
    };
    let document = DocumentRef {
        views: [ViewRef {
            view: "outline",
            revision: circuit.revision(),
            counts: ViewCountsJson {
                parts: Some(order.len()),
                shown: Some(order.len()),
                ..ViewCountsJson::default()
            },
            rows: Rows(source, order),
        }],
    };
    serde_json::to_writer(out, &document).expect("JSON serialization cannot fail");
    !needs_truncation.get()
}
