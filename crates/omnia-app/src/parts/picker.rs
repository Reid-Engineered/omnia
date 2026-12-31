//! Part picker: the place-strip category popovers and the "In use" picker (U4.2; UD2, UD4,
//! UK3, UINV5).
//!
//! [`PartPicker`] is its own view, embedded by the toolbar with `.cached(..)` (UD4). Hovering,
//! a place-flag flip and an "In use" change notify the picker only; GPUI re-runs the render of
//! its ancestors (the toolbar and the window root, `Window::mark_view_dirty`), which replay every
//! other cached child, so the sheet does not re-render for them (UINV2).
//!
//! Opening, closing and choosing never move GPUI focus (UQ14, U1.5): `Window::focus` refreshes
//! the window and so repaints the sheet (UG15). An open popover becomes the window's key target
//! instead ([`KeyTargetRouter`], `KeyTarget::Popover`): arrows, Tab and Shift+Tab move the
//! highlighted row, Enter chooses it and Esc closes the popover, wherever GPUI focus is. The
//! triggers suppress mouse-down focus, and a click outside the popover that lands outside the
//! picker is consumed, so it neither reaches the sheet (which would take focus) nor anything
//! else; a press on the picker's own buttons still switches or closes popovers.
//!
//! - Each of the twelve place-strip buttons opens a popover listing that category's built-in
//!   symbols (T2.3's library). A category with no built-in symbol is a disabled button.
//! - The "In use · N parts" picker lists the symbols already in the active document with their
//!   counts ([`in_use_entries`]); it is disabled while the document has no parts.
//! - Choosing a symbol dispatches [`PlacePart`]. Its enabled state is
//!   [`place_part_enabled`], which reads `CanvasEdits::place` (enabled in a live workspace by
//!   `U5.2`; when `false`, every symbol row is drawn disabled and choosing one changes nothing
//!   under `UINV5`).
//! - Place > Part in the menu bar (U1.5) mirrors both lists through [`part_menu`] and
//!   [`in_use_entries`], so the menu and the popovers cannot drift apart.
//!
//! Instruments have their own strip. Component categories and display names are chosen here
//! ([`SYMBOL_CATALOG`]); a library symbol missing from the table falls back to
//! "Miscellaneous" under its library name, and a test keeps the table complete.

use crate::actions::{CommandState, PlacePart, place_part_enabled};
use crate::chrome::tab_order;
use crate::chrome::toolbar::{
    DIVIDER_MARGIN, DIVIDER_WIDTH, IN_USE_PICKER_WIDTH, PICKER_HEIGHT, PICKER_RADIUS,
    PLACE_BUTTON_WIDTH, PLACE_CATEGORIES, PlaceCategory, ToolbarButton, group_divider,
};
use crate::key_target::{KeyTarget, KeyTargetRouter, Nav, PopoverId};
use crate::theme::{self, ThemeObserver};
use crate::widgets::button::{ICON_BUTTON_SIZE, no_pointer_focus};
use crate::widgets::popover::{keep_in_view, scrolled_out};
use crate::widgets::{Icon, Popover, PopoverCloseEvent, PopoverCloseReason};
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, Entity, FocusHandle, IntoElement, KeyDownEvent,
    MouseButton, Pixels, Render, Role, ScrollHandle, SharedString, Subscription, WeakEntity,
    Window, canvas, div, point, prelude::*, px, svg,
};
use omnia_doc::{Doc, SymbolId};
use omnia_parts::Catalog;
use omnia_symbols::{SymbolClass, SymbolDef, SymbolLibrary};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

/// Width of the twelve-button place strip (UK16: touching 32 px buttons).
pub const PLACE_STRIP_WIDTH: f32 = PLACE_CATEGORIES.len() as f32 * PLACE_BUTTON_WIDTH;
/// Width of the whole picker view: place strip, group hairline, "In use" picker (UK16).
pub const PART_PICKER_WIDTH: f32 =
    PLACE_STRIP_WIDTH + DIVIDER_WIDTH + 2.0 * DIVIDER_MARGIN + IN_USE_PICKER_WIDTH;
/// Height of the picker view: its buttons' click area (UK16).
pub const PART_PICKER_HEIGHT: f32 = ICON_BUTTON_SIZE;
/// Width of a category or "In use" dropdown (concept E, `design/omnia-5-sources.figcraft`).
pub const PICKER_POPOVER_WIDTH: f32 = 266.0;
/// Corner radius of a dropdown (concept E).
pub const PICKER_POPOVER_RADIUS: f32 = 11.0;
/// Dropdown header height, without its 1 px divider (concept E).
pub const PICKER_HEADER_HEIGHT: f32 = 39.0;
/// Two-line row height, with descriptions on (concept E).
pub const PICKER_ROW_HEIGHT: f32 = 45.0;
/// One-line row height, with descriptions off (U6.3).
pub const PICKER_ROW_HEIGHT_COMPACT: f32 = 32.0;
/// Left padding of a row, so its symbol sits 18 px from the dropdown's edge (concept E).
const PICKER_ROW_PADDING: f32 = 11.0;
/// A row's part symbol size (concept E).
pub const PICKER_SYMBOL_SIZE: f32 = 18.0;
/// The tallest a dropdown's list grows before it scrolls.
pub const PICKER_LIST_MAX_HEIGHT: f32 = 480.0;
/// Room kept above and below a dropdown in a short window (toolbar, title bar, margins).
const PICKER_LIST_WINDOW_RESERVE: f32 = 160.0;
/// The picker's key target while one of its popovers is open (UQ14).
pub const PART_PICKER_POPOVER: PopoverId = PopoverId("part-picker");
/// Category id that catches library symbols missing from [`SYMBOL_CATALOG`].
pub const FALLBACK_CATEGORY: &str = "misc";

/// One built-in symbol as the part dropdowns list it (U4.2; concept E, U6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CatalogPart {
    /// The library symbol's name.
    pub name: &'static str,
    /// A [`PLACE_CATEGORIES`] id.
    pub category: &'static str,
    /// The display name.
    pub label: &'static str,
    /// The quiet heading the part is listed under, if any; ungrouped parts come first.
    pub group: Option<&'static str>,
    /// The second line of its row (`docs/omnia-5-review.md` item 7).
    pub description: &'static str,
}

const fn part(
    name: &'static str,
    category: &'static str,
    label: &'static str,
    group: Option<&'static str>,
    description: &'static str,
) -> CatalogPart {
    CatalogPart {
        name,
        category,
        label,
        group,
        description,
    }
}

/// Every built-in symbol, in display order within its category (chosen, U4.2, U6.3).
///
/// Ground sits with the sources, as the place strip's first category groups the parts a
/// circuit is referenced and driven from. The sources follow concept E
/// (`design/omnia-5-sources.figcraft`): Ground, then Independent and Dependent groups.
pub const SYMBOL_CATALOG: &[CatalogPart] = &[
    part(
        "Ground-COM-General",
        "sources",
        "Ground",
        None,
        "Sets the 0 V reference",
    ),
    part(
        "Source-COM-DC",
        "sources",
        "DC voltage",
        Some("Independent"),
        "Maintains a fixed voltage",
    ),
    part(
        "Source-COM-AC",
        "sources",
        "AC voltage",
        Some("Independent"),
        "Generates a sine wave",
    ),
    part(
        "Source-COM-Square",
        "sources",
        "Pulse voltage",
        Some("Independent"),
        "Repeats high and low levels",
    ),
    part(
        "Source-COM-Current",
        "sources",
        "DC current",
        Some("Independent"),
        "Supplies a constant current",
    ),
    part(
        "Source-Omnia-VCCS",
        "sources",
        "VCCS",
        Some("Dependent"),
        "Voltage-controlled current",
    ),
    part(
        "Source-Omnia-VCVS",
        "sources",
        "VCVS",
        Some("Dependent"),
        "Voltage-controlled voltage",
    ),
    part(
        "Resistor-IEEE-Standard",
        "basic",
        "Resistor",
        None,
        "Opposes current",
    ),
    part(
        "Resistor-IEEE-Potentiometer",
        "basic",
        "Potentiometer",
        None,
        "Adjustable resistive divider",
    ),
    part(
        "Capacitor-IEEE-NonPolarized",
        "basic",
        "Capacitor",
        None,
        "Stores charge, blocks DC",
    ),
    part(
        "Inductor-COM-Air",
        "basic",
        "Inductor",
        None,
        "Stores energy in a magnetic field",
    ),
    part(
        "Capacitor-IEEE-Polarized",
        "basic",
        "Electrolytic capacitor",
        Some("Specialized"),
        "Polarized bulk capacitance with ESR",
    ),
    part(
        "Capacitor-IEC-NonPolarized",
        "basic",
        "Ceramic MLCC capacitor",
        Some("Specialized"),
        "Non-polarized decoupling cap with ESR",
    ),
    part(
        "Inductor-COM-Ferrite-Bead",
        "basic",
        "Ferrite bead",
        Some("Specialized"),
        "Suppresses high-frequency EMI noise",
    ),
    part(
        "Fuse-IEC",
        "basic",
        "Fuse",
        Some("Protection"),
        "Protects against overcurrent",
    ),
    part(
        "Resistor-IEEE-Varistor",
        "basic",
        "Varistor (MOV)",
        Some("Protection"),
        "Clamps high-voltage transients",
    ),
    part(
        "Miscellaneous-COM-Crystal_Oscillator",
        "basic",
        "Quartz crystal",
        Some("Timing"),
        "Precision resonant frequency reference",
    ),
    part(
        "Diode-COM-Standard",
        "diodes",
        "Diode",
        None,
        "Conducts in one direction",
    ),
    part(
        "Diode-COM-Shottky",
        "diodes",
        "Schottky diode",
        None,
        "Low forward-voltage fast diode",
    ),
    part(
        "Diode-COM-Zener",
        "diodes",
        "Zener / TVS diode",
        None,
        "Regulates or clamps reverse voltage",
    ),
    part(
        "Diode-Omnia-SeriesPair",
        "diodes",
        "Dual diode (series)",
        None,
        "Two diodes in series with a centre tap",
    ),
    part(
        "Diode-COM-Photodiode",
        "diodes",
        "Photodiode",
        Some("Opto & Tuning"),
        "Senses optical power as photocurrent",
    ),
    part(
        "Diode-COM-Varicap",
        "diodes",
        "Varactor diode",
        Some("Opto & Tuning"),
        "Voltage-controlled tuning capacitance",
    ),
    part(
        "Transistor-COM-BJT-NPN",
        "transistors",
        "BJT (NPN)",
        Some("Bipolar"),
        "Current-controlled switch or amplifier",
    ),
    part(
        "Transistor-COM-BJT-PNP",
        "transistors",
        "BJT (PNP)",
        Some("Bipolar"),
        "Current-controlled switch or amplifier",
    ),
    part(
        "Transistor-COM-Darlington-NPN",
        "transistors",
        "Darlington (NPN)",
        Some("Bipolar"),
        "High-gain cascaded NPN pair",
    ),
    part(
        "Transistor-COM-Darlington-PNP",
        "transistors",
        "Darlington (PNP)",
        Some("Bipolar"),
        "High-gain cascaded PNP pair",
    ),
    part(
        "Transistor-COM-Phototransitor",
        "transistors",
        "Phototransistor",
        Some("Bipolar"),
        "Light-sensitive NPN transistor",
    ),
    part(
        "Transistor-COM-MOSFET-N-Enhancement",
        "transistors",
        "MOSFET (N-channel)",
        Some("MOSFET"),
        "Voltage-controlled switch or amplifier",
    ),
    part(
        "Transistor-COM-MOSFET-P-Enhancement",
        "transistors",
        "MOSFET (P-channel)",
        Some("MOSFET"),
        "Voltage-controlled switch or amplifier",
    ),
    part(
        "Transistor-Omnia-JFET-N",
        "transistors",
        "JFET (N-channel)",
        Some("JFET"),
        "Depletion-mode low-noise FET",
    ),
    part(
        "Transistor-Omnia-JFET-P",
        "transistors",
        "JFET (P-channel)",
        Some("JFET"),
        "Depletion-mode P-channel FET",
    ),
    part(
        "Thyristor-Omnia-SCR",
        "transistors",
        "SCR thyristor",
        Some("Thyristors"),
        "Latching silicon-controlled rectifier",
    ),
    part(
        "Thyristor-Omnia-TRIAC",
        "transistors",
        "TRIAC",
        Some("Thyristors"),
        "Bidirectional AC power switch",
    ),
    part(
        "IC-COM-OpAmp",
        "analog",
        "Op-amp",
        None,
        "Amplifies the difference of its inputs",
    ),
    part(
        "IC-Omnia-Comparator",
        "analog",
        "Comparator",
        None,
        "Compares two analog input voltages",
    ),
    part(
        "IC-Omnia-Timer555",
        "analog",
        "555 timer",
        None,
        "Astable or monostable timer IC",
    ),
    part(
        "Optocoupler-Omnia-NPN",
        "analog",
        "Optocoupler (NPN)",
        None,
        "Uses light to isolate input and output",
    ),
    part(
        "Optocoupler-Omnia-NPN-Base",
        "analog",
        "Optocoupler (6-pin)",
        None,
        "Isolator with a phototransistor base pin",
    ),
    part(
        "Reference-Omnia-Shunt",
        "analog",
        "Shunt reference",
        None,
        "Adjustable precision voltage reference",
    ),
    part(
        "IC-COM-Logic-AND",
        "logic",
        "AND gate",
        Some("Gates"),
        "Outputs high when all inputs are high",
    ),
    part(
        "IC-COM-Logic-OR",
        "logic",
        "OR gate",
        Some("Gates"),
        "Outputs high when any input is high",
    ),
    part(
        "IC-COM-Logic-NAND",
        "logic",
        "NAND gate",
        Some("Gates"),
        "Inverted AND logic gate",
    ),
    part(
        "IC-COM-Logic-NOR",
        "logic",
        "NOR gate",
        Some("Gates"),
        "Inverted OR logic gate",
    ),
    part(
        "IC-COM-Logic-XOR",
        "logic",
        "XOR gate",
        Some("Gates"),
        "Outputs high when inputs differ",
    ),
    part(
        "IC-COM-Logic-XNOR",
        "logic",
        "XNOR gate",
        Some("Gates"),
        "Outputs high when inputs match",
    ),
    part(
        "IC-COM-Logic-Inverter",
        "logic",
        "Inverter (NOT)",
        Some("Single-input"),
        "Inverts a digital logic level",
    ),
    part(
        "IC-COM-Logic-Buffer",
        "logic",
        "Buffer",
        Some("Single-input"),
        "Strengthens a digital logic drive",
    ),
    part(
        "IC-COM-Schmitt-Inverted",
        "logic",
        "Schmitt inverter",
        Some("Single-input"),
        "Inverting gate with input hysteresis",
    ),
    part(
        "IC-COM-Schmitt",
        "logic",
        "Schmitt buffer",
        Some("Single-input"),
        "Non-inverting gate with hysteresis",
    ),
    part(
        "Buffer-Omnia-EnableLow",
        "logic",
        "Tri-state buffer (/OE)",
        Some("Single-input"),
        "Buffer enabled by a low level",
    ),
    part(
        "Buffer-Omnia-EnableHigh",
        "logic",
        "Tri-state buffer (OE)",
        Some("Single-input"),
        "Buffer enabled by a high level",
    ),
    part(
        "IC-COM-FlipFlop-ClockedD",
        "logic",
        "D flip-flop",
        Some("Sequential"),
        "Edge-triggered 1-bit storage latch",
    ),
    part(
        "Diode-COM-LED",
        "indicators",
        "LED",
        Some("Light"),
        "Emits light when forward-biased",
    ),
    part(
        "Miscellaneous-COM-Lamp-Indicator",
        "indicators",
        "Indicator lamp",
        Some("Light"),
        "Incandescent panel indicator lamp",
    ),
    part(
        "Audio-COM-Buzzer",
        "indicators",
        "Buzzer",
        Some("Audio"),
        "Piezo or magnetic sounder",
    ),
    part(
        "Audio-COM-Loudspeaker",
        "indicators",
        "Loudspeaker",
        Some("Audio"),
        "Dynamic electro-acoustic speaker",
    ),
    part(
        "Audio-IEEE-Microphone",
        "indicators",
        "Microphone",
        Some("Audio"),
        "Electret acoustic transducer",
    ),
    part(
        "Power-Omnia-RailPos",
        "power",
        "Supply rail (+)",
        None,
        "Labels a positive supply net",
    ),
    part(
        "Power-Omnia-RailNeg",
        "power",
        "Supply rail (-)",
        None,
        "Labels a negative supply net",
    ),
    part(
        "Regulator-Omnia-3Pin",
        "power",
        "Linear regulator",
        Some("Regulators"),
        "Fixed or adjustable voltage regulator",
    ),
    part(
        "Regulator-Omnia-Enable",
        "power",
        "Regulator with enable",
        Some("Regulators"),
        "Linear regulator with an enable pin",
    ),
    part(
        "IC-Omnia-Switcher",
        "power",
        "Switching regulator",
        Some("Regulators"),
        "Buck or boost DC-DC converter",
    ),
    part(
        "IC-Omnia-Driver",
        "power",
        "Motor / gate driver",
        Some("Drivers"),
        "H-bridge, sink or MOSFET gate driver",
    ),
    part(
        "Source-COM-Battery-Single",
        "power",
        "Battery cell",
        Some("Batteries"),
        "Single electrochemical cell with Rint",
    ),
    part(
        "Source-COM-Battery-Multiple",
        "power",
        "Battery pack",
        Some("Batteries"),
        "Multi-cell battery pack with Rint",
    ),
    part(
        "Source-COM-Photovoltaic",
        "power",
        "Solar cell",
        Some("Batteries"),
        "Photovoltaic energy source",
    ),
    part(
        "Resistor-IEEE-Thermistor",
        "misc",
        "Thermistor / RTD",
        Some("Sensors"),
        "Temperature-sensitive resistance",
    ),
    part(
        "Resistor-IEEE-Photoresistor",
        "misc",
        "Photoresistor (LDR)",
        Some("Sensors"),
        "Light-dependent resistance",
    ),
    part(
        "Sensor-Omnia-3Pin",
        "misc",
        "Active sensor (3-pin)",
        Some("Sensors"),
        "Temperature, Hall or current sensor",
    ),
    part(
        "Connector-Omnia-2Pin",
        "misc",
        "2-pin connector",
        Some("Connectors"),
        "2-pin header, terminal or power jack",
    ),
    part(
        "Connector-Omnia-4Pin",
        "misc",
        "4-pin connector",
        Some("Connectors"),
        "Multi-pin header, USB or bus jack",
    ),
    part(
        "Relay-IEEE-SPST-NO",
        "electromech",
        "Relay (SPST-NO)",
        Some("Relays"),
        "Coil-actuated single-pole relay",
    ),
    part(
        "Relay-IEEE-SPDT",
        "electromech",
        "Relay (SPDT)",
        Some("Relays"),
        "Coil-actuated changeover relay",
    ),
    part(
        "Transformer-COM-Standard",
        "electromech",
        "Transformer",
        Some("Magnetics"),
        "Magnetically coupled dual winding",
    ),
    part(
        "Transformer-COM-Center",
        "electromech",
        "Center-tap transformer",
        Some("Magnetics"),
        "Split-secondary coupled transformer",
    ),
    part(
        "Switch-COM-SPST",
        "switches",
        "SPST switch",
        None,
        "Single-pole single-throw switch",
    ),
    part(
        "Switch-COM-SPDT",
        "switches",
        "SPDT switch",
        None,
        "Single-pole changeover switch",
    ),
    part(
        "Switch-COM-Pushbutton-NO",
        "switches",
        "Pushbutton",
        None,
        "Momentary tactile switch",
    ),
    part(
        "Switch-COM-Pushbutton-NC",
        "switches",
        "Pushbutton (NC)",
        None,
        "Opens its contact while pressed",
    ),
];

/// Symbols whose pins carry package numbers of one device rather than a function, so there is no
/// generic part to place. They are listed for their display names only.
const PACKAGE_SYMBOLS: &[CatalogPart] = &[
    part(
        "IC-Omnia-DIP8",
        "analog",
        "8-pin IC",
        None,
        "Numbered 8-pin package",
    ),
    part(
        "IC-Omnia-DIP16",
        "power",
        "16-pin IC",
        None,
        "Numbered 16-pin package",
    ),
];

/// The base symbol's name of a package variant (`<base>-Pkg-<package>`: the same drawing with
/// that package's pin numbers, `PINV3`), or `name` itself.
fn base_symbol_name(name: &str) -> &str {
    name.split_once("-Pkg-").map_or(name, |(base, _)| base)
}

/// Whether `def` is placed only as a named catalog part, from the component browser, and not
/// from the place strip or the Place menu.
pub fn browser_only(def: &SymbolDef) -> bool {
    base_symbol_name(def.name) != def.name
        || PACKAGE_SYMBOLS.iter().any(|part| part.name == def.name)
}

/// The catalog row of `def` ([`SYMBOL_CATALOG`], else a "Miscellaneous" row under its
/// library name), with its index for ordering. A package variant has its base symbol's row.
fn catalog_part(def: &SymbolDef) -> (usize, CatalogPart) {
    SYMBOL_CATALOG
        .iter()
        .chain(PACKAGE_SYMBOLS)
        .enumerate()
        .find(|(_, part)| part.name == base_symbol_name(def.name))
        .map_or(
            (
                SYMBOL_CATALOG.len() + PACKAGE_SYMBOLS.len(),
                CatalogPart {
                    name: def.name,
                    category: FALLBACK_CATEGORY,
                    label: def.name,
                    group: None,
                    description: "",
                },
            ),
            |(index, part)| (index, *part),
        )
}

/// The category id and display name of `def` ([`SYMBOL_CATALOG`], else the fallback).
pub fn symbol_category(def: &SymbolDef) -> (&'static str, &'static str) {
    let (_, part) = catalog_part(def);
    (part.category, part.label)
}

/// Where `def` is placed from: its category's index in [`PLACE_CATEGORIES`], or `None` when no
/// category offers it (an instrument, placed from its own strip). Agrees with
/// [`category_entries`].
pub fn place_category(def: &SymbolDef) -> Option<usize> {
    if def.class == SymbolClass::Instrument {
        return None;
    }
    let (id, _) = symbol_category(def);
    PLACE_CATEGORIES
        .iter()
        .position(|category| category.id == id)
}

/// One symbol row in a category popover or the Place > Part menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickerEntry {
    pub symbol: SymbolId,
    pub label: &'static str,
    /// The library symbol's name (its thumbnail, `assets::symbol_thumb_path`).
    pub name: &'static str,
    pub group: Option<&'static str>,
    pub description: &'static str,
}

/// One row of the "In use" picker: a component and how many of it the document holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InUseEntry {
    pub symbol: SymbolId,
    /// The catalog part the row counts and places, or `None` for the symbol's own row. Parts
    /// that share a drawing can be different devices, so the symbol alone does not name one.
    pub source: Option<Arc<str>>,
    pub label: SharedString,
    pub name: &'static str,
    pub description: SharedString,
    pub count: usize,
}

/// One category of the Place > Part menu, in place-strip order (U1.5 reads this).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartMenuGroup {
    pub category: PlaceCategory,
    pub entries: Vec<PickerEntry>,
}

/// Orders rows by display name, then by lowest symbol id (determinism rule).
fn by_label_then_id(a: (&str, SymbolId), b: (&str, SymbolId)) -> std::cmp::Ordering {
    a.0.cmp(b.0).then(a.1.0.cmp(&b.1.0))
}

/// The built-in symbols of category `category_id`, in [`SYMBOL_CATALOG`] order (ungrouped
/// parts first, then each group in the order it first appears), then by lowest id.
pub fn category_entries(library: &SymbolLibrary, category_id: &str) -> Vec<PickerEntry> {
    let mut entries: Vec<(usize, PickerEntry)> = library
        .iter()
        .filter(|def| def.class != SymbolClass::Instrument && !browser_only(def))
        .filter_map(|def| {
            let (order, part) = catalog_part(def);
            (part.category == category_id).then_some((
                order,
                PickerEntry {
                    symbol: def.id,
                    label: part.label,
                    name: def.name,
                    group: part.group,
                    description: part.description,
                },
            ))
        })
        .collect();
    let group_rank = |group: Option<&str>| {
        group.map_or(0, |group| {
            1 + SYMBOL_CATALOG
                .iter()
                .position(|part| part.group == Some(group))
                .unwrap_or(SYMBOL_CATALOG.len())
        })
    };
    entries.sort_by(|(ao, a), (bo, b)| {
        group_rank(a.group)
            .cmp(&group_rank(b.group))
            .then(ao.cmp(bo))
            .then(by_label_then_id((a.label, a.symbol), (b.label, b.symbol)))
    });
    entries.into_iter().map(|(_, entry)| entry).collect()
}

/// Every place-strip category with its symbols, in strip order; empty categories included so
/// the menu can show them disabled (UD2: Place > Part ▸ by category).
pub fn part_menu(library: &SymbolLibrary) -> Vec<PartMenuGroup> {
    PLACE_CATEGORIES
        .iter()
        .map(|category| PartMenuGroup {
            category: *category,
            entries: category_entries(library, category.id),
        })
        .collect()
}

/// The components already in `doc` with their part counts, by display name, then symbol id, then
/// catalog id.
///
/// The parts the place strip offers, and definitions the built-in catalog does not hold, count
/// under their symbol. Every other catalog part has its own row, so choosing a row places that
/// part again.
///
/// The counts sum to [`Doc::part_count`]. A part whose symbol is not in `library` is listed
/// as "Unknown symbol" rather than dropped, so the sum still holds.
pub fn in_use_entries(doc: &Doc, library: &SymbolLibrary) -> Vec<InUseEntry> {
    let catalog = Catalog::builtin();
    // Looked up once per definition, however many parts share it.
    let named: BTreeMap<_, _> = doc
        .part_defs()
        .filter(|(_, def)| {
            catalog
                .is_symbol_default(&def.source_id, def.symbol)
                .is_some_and(|default| {
                    !default || library.try_get(def.symbol).is_some_and(browser_only)
                })
        })
        .collect();
    let mut counts: BTreeMap<(SymbolId, Option<Arc<str>>), (usize, _)> = BTreeMap::new();
    for (id, part) in doc.parts() {
        let own = doc.part_def_id(id).and_then(|def| named.get(&def).copied());
        let key = (part.symbol, own.map(|def| Arc::clone(&def.source_id)));
        counts.entry(key).or_insert((0, own)).0 += 1;
    }
    let mut entries: Vec<InUseEntry> = counts
        .into_iter()
        .map(|((symbol, source), (count, own))| {
            let (label, name, description) = if symbol.index() < library.len() {
                let def = library.get(symbol);
                let (_, part) = catalog_part(def);
                (part.label, def.name, part.description)
            } else {
                ("Unknown symbol", "", "")
            };
            let (label, description) = match own {
                Some(def) => (
                    Arc::clone(&def.name).into(),
                    Arc::clone(&def.description).into(),
                ),
                None => (label.into(), description.into()),
            };
            InUseEntry {
                symbol,
                source,
                label,
                name,
                description,
                count,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        by_label_then_id((&a.label, a.symbol), (&b.label, b.symbol)).then(a.source.cmp(&b.source))
    });
    entries
}

/// Label of the "In use" picker for `count` parts (UK3: "In use · N parts").
pub fn in_use_label(count: usize) -> String {
    if count == 1 {
        "In use · 1 part".to_owned()
    } else {
        format!("In use · {count} parts")
    }
}

/// Which picker popover is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickerPopover {
    /// The popover of `PLACE_CATEGORIES[index]`.
    Category(usize),
    /// The "In use" list.
    InUse,
}

/// The place strip and the "In use" picker (U4.2). Embed with `.cached(..)` at
/// [`PART_PICKER_WIDTH`] x [`PART_PICKER_HEIGHT`] (UD4).
pub struct PartPicker {
    state: Entity<CommandState>,
    /// Symbols per category, in [`PLACE_CATEGORIES`] order; fixed for the library's lifetime.
    categories: Vec<Vec<PickerEntry>>,
    in_use: Vec<InUseEntry>,
    in_use_total: usize,
    /// The one `CommandState` value the picker shows: [`place_part_enabled`].
    place_enabled: bool,
    open: Option<PickerPopover>,
    /// The keyboard-highlighted row of the open popover (UQ14: rows never take focus).
    highlight: Option<usize>,
    /// The popover that closed on this very press: click-outside fires on mouse-down before
    /// the trigger's own handler, so that press must not reopen it. Cleared on the next tick.
    suppress_press: Option<PickerPopover>,
    category_focus: Vec<FocusHandle>,
    in_use_focus: FocusHandle,
    /// The window's key-target router while a popover is open.
    router: Option<WeakEntity<KeyTargetRouter>>,
    /// The picker's own bounds, recorded at prepaint: a click-outside inside them is a press
    /// on a picker button, which handles it, and is not consumed.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Two-line rows with descriptions, else one line (U6.3, `Prefs::wiring.part_descriptions`).
    show_descriptions: bool,
    /// The row pressed with the mouse; it is chosen on release over the same row (UG16).
    pressed_row: Option<usize>,
    /// The open popover's row list, scrolled to keep the keyboard highlight in view.
    scroll: ScrollHandle,
    /// The list child the keyboard last scrolled to, kept in view as the window changes size. The
    /// wheel lets go of it.
    follow: Option<usize>,
    /// A key moved to, or asked for, a row outside the list's view. Enter chooses nothing until
    /// the next frame shows it.
    revealing: bool,
    renders: u64,
    _state_subscription: Subscription,
    theme_observer: ThemeObserver,
}

impl PartPicker {
    /// Creates the picker over `library`, observing the per-window `state`.
    pub fn new(
        state: Entity<CommandState>,
        library: Arc<SymbolLibrary>,
        cx: &mut Context<Self>,
    ) -> Self {
        let place_enabled = place_part_enabled(state.read(cx));
        let subscription = cx.observe(&state, |this, entity, cx| {
            let next = place_part_enabled(entity.read(cx));
            if next != this.place_enabled {
                this.place_enabled = next;
                // The flag is drawn only on the rows of an open popover; while all are
                // closed nothing visible changes, and the next open renders the new value.
                if this.open.is_some() {
                    cx.notify();
                }
            }
        });
        Self {
            theme_observer: ThemeObserver::default(),
            state,
            categories: part_menu(&library)
                .into_iter()
                .map(|group| group.entries)
                .collect(),
            in_use: Vec::new(),
            in_use_total: 0,
            place_enabled,
            open: None,
            highlight: None,
            suppress_press: None,
            category_focus: PLACE_CATEGORIES
                .iter()
                .enumerate()
                .map(|(index, _)| {
                    cx.focus_handle()
                        .tab_index(tab_order::TOOLBAR_PLACE_STRIP + index as isize)
                        .tab_stop(true)
                })
                .collect(),
            in_use_focus: cx
                .focus_handle()
                .tab_index(tab_order::TOOLBAR_IN_USE)
                .tab_stop(true),
            router: None,
            bounds: Rc::new(Cell::new(Bounds::default())),
            show_descriptions: crate::workspace::part_descriptions_pref(cx),
            pressed_row: None,
            scroll: ScrollHandle::new(),
            follow: None,
            revealing: false,
            renders: 0,
            _state_subscription: subscription,
        }
    }

    /// Symbols of `PLACE_CATEGORIES[index]`, as its popover lists them.
    pub fn category(&self, index: usize) -> &[PickerEntry] {
        &self.categories[index]
    }

    /// The "In use" rows, as its popover lists them.
    pub fn in_use(&self) -> &[InUseEntry] {
        &self.in_use
    }

    /// The part total shown on the "In use" picker.
    pub fn in_use_total(&self) -> usize {
        self.in_use_total
    }

    /// Recomputes the "In use" list from the active document; notifies only on a change.
    pub fn follow_document(&mut self, doc: &Doc, library: &SymbolLibrary, cx: &mut Context<Self>) {
        let entries = in_use_entries(doc, library);
        let total = doc.part_count();
        if entries != self.in_use || total != self.in_use_total {
            self.in_use = entries;
            self.in_use_total = total;
            if self.in_use_total == 0 && self.open == Some(PickerPopover::InUse) {
                self.dismiss(cx);
            } else if self.open == Some(PickerPopover::InUse) {
                self.highlight = None;
                self.follow = None;
            }
            cx.notify();
        }
    }

    /// Shows or hides the description line of every row (U6.3). Grouping, order, keyboard
    /// navigation and choosing are unchanged; an open popover re-renders in place.
    pub fn set_show_descriptions(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.show_descriptions != show {
            self.show_descriptions = show;
            if self.open.is_some() {
                // Row heights change, so keep the keyboard highlight in view.
                self.follow = self.highlight.map(|row| self.row_child_index(row));
                cx.notify();
            }
        }
    }

    /// Whether rows show their description line.
    pub fn shows_descriptions(&self) -> bool {
        self.show_descriptions
    }

    /// Which popover is open, if any.
    pub fn open_popover(&self) -> Option<PickerPopover> {
        self.open
    }

    /// Focus handle of a popover's trigger (tests and focus order, U4.5).
    pub fn trigger_focus(&self, popover: PickerPopover) -> &FocusHandle {
        match popover {
            PickerPopover::Category(index) => &self.category_focus[index],
            PickerPopover::InUse => &self.in_use_focus,
        }
    }

    /// How many times this view has rendered.
    pub fn render_count(&self) -> u64 {
        self.renders
    }

    fn can_open(&self, popover: PickerPopover) -> bool {
        match popover {
            PickerPopover::Category(index) => !self.categories[index].is_empty(),
            PickerPopover::InUse => self.in_use_total > 0,
        }
    }

    /// The keyboard-highlighted row of the open popover, if any.
    pub fn highlighted(&self) -> Option<usize> {
        self.highlight
    }

    /// What each of the open popover's rows places, in display order.
    fn open_rows(&self) -> Vec<PlacePart> {
        match self.open {
            Some(PickerPopover::Category(index)) => self.categories[index]
                .iter()
                .map(|e| PlacePart {
                    symbol: e.symbol,
                    source: None,
                })
                .collect(),
            Some(PickerPopover::InUse) => self
                .in_use
                .iter()
                .map(|e| PlacePart {
                    symbol: e.symbol,
                    source: e.source.clone(),
                })
                .collect(),
            None => Vec::new(),
        }
    }

    /// Opens `popover` (closing any other) or closes it if it is the open one. The open
    /// popover becomes the key target; GPUI focus does not move (UQ14).
    fn toggle(&mut self, popover: PickerPopover, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open(popover) {
            return;
        }
        if self.open == Some(popover) {
            self.dismiss(cx);
            return;
        }
        self.open = Some(popover);
        self.reset_list_state();
        if let Some(router) = KeyTargetRouter::for_window(window, cx) {
            let picker = cx.weak_entity();
            router.update(cx, |router, _| {
                router.open(
                    KeyTarget::Popover(PART_PICKER_POPOVER),
                    picker.clone(),
                    Rc::new(move |nav, window, cx| {
                        let _ = picker.update(cx, |picker, cx| picker.nav(nav, window, cx));
                    }),
                )
            });
            self.router = Some(router.downgrade());
        }
        cx.notify();
    }

    /// Closes any open popover and returns the key target (used when a modal opens).
    pub fn close_popover(&mut self, cx: &mut Context<Self>) {
        if self.open.is_some() {
            self.dismiss(cx);
        }
    }

    /// Closes the open popover and returns the key target to where it was.
    fn dismiss(&mut self, cx: &mut Context<Self>) {
        self.open = None;
        self.reset_list_state();
        if let Some(router) = self.router.take().and_then(|router| router.upgrade()) {
            router.update(cx, |router, _| {
                router.close(KeyTarget::Popover(PART_PICKER_POPOVER))
            });
        }
        cx.notify();
    }

    /// Clears the per-opening list state, so every popover opens at the top with no highlight
    /// and no press carried over from an earlier opening. A fresh handle also drops any
    /// pending scroll-to-item request.
    fn reset_list_state(&mut self) {
        self.highlight = None;
        self.pressed_row = None;
        self.scroll = ScrollHandle::new();
        self.follow = None;
    }

    /// The list child to scroll into view for row `row`. Moving back onto the first row of a
    /// headed group brings its heading into view too.
    fn scroll_child_for(&self, row: usize, forward: bool) -> usize {
        let child = self.row_child_index(row);
        let Some(PickerPopover::Category(index)) = self.open else {
            return child;
        };
        let entries = &self.categories[index];
        let starts_headed_group = entries[row].group.is_some()
            && (row == 0 || entries[row - 1].group != entries[row].group);
        if !forward && starts_headed_group {
            child - 1
        } else {
            child
        }
    }

    /// Whether the highlighted row is outside the list's view as last drawn.
    fn highlight_hidden(&self) -> bool {
        self.highlight
            .is_some_and(|row| scrolled_out(&self.scroll, self.row_child_index(row)))
    }

    /// Holds Enter until the next frame shows the highlighted row.
    fn hold_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revealing = true;
        cx.on_next_frame(window, |this, _, _| this.revealing = false);
    }

    /// A navigation key while a popover is the key target (UD3, UQ14).
    fn nav(&mut self, nav: Nav, window: &mut Window, cx: &mut Context<Self>) {
        if self.open.is_none() {
            return;
        }
        match nav {
            Nav::Cancel => self.dismiss(cx),
            Nav::Down | Nav::Next | Nav::Up | Nav::Prev => {
                // Only enabled rows are reachable (UD2); with placing off there are none.
                let rows = if self.place_enabled {
                    self.open_rows().len()
                } else {
                    0
                };
                let forward = matches!(nav, Nav::Down | Nav::Next);
                let next = step_highlight(self.highlight, rows, forward);
                if next != self.highlight {
                    self.highlight = next;
                    self.follow = next.map(|row| self.scroll_child_for(row, forward));
                    if self.highlight_hidden() {
                        self.hold_confirm(window, cx);
                    }
                    cx.notify();
                }
            }
            Nav::Confirm => {
                // Enter acts on a row the user can see; a hidden one is shown first.
                if self.revealing {
                    return;
                }
                if self.highlight_hidden() {
                    self.follow = self.highlight.map(|row| self.row_child_index(row));
                    self.hold_confirm(window, cx);
                    cx.notify();
                    return;
                }
                let rows = self.open_rows();
                if let Some(part) = self.highlight.and_then(|row| rows.get(row)) {
                    self.choose(part, window, cx);
                }
            }
            Nav::Left | Nav::Right => {}
        }
    }

    /// A mouse press on a trigger: toggles, unless this press already closed it.
    fn press(&mut self, popover: PickerPopover, window: &mut Window, cx: &mut Context<Self>) {
        if self.suppress_press.take() == Some(popover) {
            // This press closed the popover through click-outside; it must not reopen it.
            return;
        }
        self.toggle(popover, window, cx);
    }

    fn close(
        &mut self,
        popover: PickerPopover,
        reason: PopoverCloseReason,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open != Some(popover) {
            return;
        }
        self.dismiss(cx);
        if reason == PopoverCloseReason::ClickOutside {
            if self.bounds.get().contains(&window.mouse_position()) {
                // A press on one of the picker's own buttons: its handler runs next.
                self.suppress_press = Some(popover);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::ZERO).await;
                    let _ = this.update(cx, |this, _| this.suppress_press = None);
                })
                .detach();
            } else {
                // Anywhere else the press only dismisses: the sheet must not take focus
                // from it while another chrome control holds focus (UQ14).
                cx.stop_propagation();
            }
        }
    }

    /// Chooses `part`: closes any open popover and dispatches it when placing is enabled, else
    /// does nothing.
    fn choose(&mut self, part: &PlacePart, window: &mut Window, cx: &mut Context<Self>) {
        // Re-check `enabled` first (UINV5): a disabled row never reaches here, but the flag
        // may have flipped since the frame was drawn.
        if !place_part_enabled(self.state.read(cx)) {
            return;
        }
        if self.open.is_some() {
            self.dismiss(cx);
        }
        window.dispatch_action(Box::new(part.clone()), cx);
    }

    /// One part row (concept E, `docs/omnia-5-review.md` item 7): the part's own symbol, its
    /// name and, with descriptions on, a description line; `trailing` is the "In use" count.
    fn part_row(&self, spec: RowSpec, cx: &mut Context<Self>) -> AnyElement {
        let RowSpec {
            row,
            id,
            name,
            label,
            description,
            trailing,
            aria,
            part,
        } = spec;
        let t = theme::theme(cx);
        let enabled = self.place_enabled;
        // A disabled row never shows the highlight, even if placing turned off under it.
        let highlighted = enabled && self.highlight == Some(row);
        let two_lines = self.show_descriptions && !description.is_empty();
        let selector = id.clone();
        let mut text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(
                div()
                    .truncate()
                    .font_family("Inter")
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_size(px(13.0))
                    .text_color(theme::color(if enabled {
                        t.text_primary
                    } else {
                        t.text_secondary
                    }))
                    .child(label),
            );
        if two_lines {
            text = text.child(
                div()
                    .truncate()
                    .font_family("Inter")
                    .text_size(px(11.5))
                    .text_color(theme::color(t.text_secondary))
                    .child(description.clone()),
            );
        }
        let row_el = no_pointer_focus(div().id(SharedString::from(id)))
            .debug_selector(move || selector)
            .role(Role::MenuItem)
            .aria_label(aria)
            .when(!description.is_empty(), |row| {
                row.aria_description(description.clone())
            })
            .when(!enabled, |row| row.aria_description("unavailable"))
            .flex_none()
            .mx(px(6.0))
            .h(px(if two_lines {
                PICKER_ROW_HEIGHT
            } else {
                PICKER_ROW_HEIGHT_COMPACT
            }))
            .pl(px(PICKER_ROW_PADDING))
            .pr(px(10.0))
            .rounded(px(7.0))
            .flex()
            .items_center()
            .gap(px(12.0))
            // The border is always drawn so a keyboard highlight never shifts the row.
            .border_1()
            .border_color(theme::color(if highlighted {
                t.focus_ring
            } else {
                t.bg_card
            }))
            .when(highlighted, |row| row.bg(theme::color(t.bg_raised)))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(|style| style.bg(theme::color(t.bg_raised)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pressed_row = Some(row);
                        }),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            if this.pressed_row.take() == Some(row) {
                                this.choose(&part, window, cx);
                            }
                        }),
                    )
            })
            .child(
                div()
                    .size(px(PICKER_SYMBOL_SIZE))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!name.is_empty(), |slot| {
                        slot.child(
                            svg()
                                .path(crate::assets::symbol_thumb_path(name))
                                .size(px(PICKER_SYMBOL_SIZE))
                                .text_color(theme::color(if enabled {
                                    t.text_primary
                                } else {
                                    t.text_secondary
                                })),
                        )
                    }),
            )
            .child(text)
            .when_some(trailing, |row, trailing| {
                row.child(
                    div()
                        .flex_none()
                        .font_family("Inter")
                        .text_size(px(11.5))
                        .text_color(theme::color(t.text_secondary))
                        .child(trailing),
                )
            });
        row_el.into_any_element()
    }

    /// A dropdown (concept E): a header with the title and part count, then `rows` in a list
    /// that scrolls past [`PICKER_LIST_MAX_HEIGHT`] or the window's height.
    fn popover(
        &self,
        popover: PickerPopover,
        rows: Vec<AnyElement>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Popover {
        let t = theme::theme(cx);
        let (id, title, count) = match popover {
            PickerPopover::Category(index) => {
                let category = PLACE_CATEGORIES[index];
                (
                    format!("toolbar-place-{}-popover", category.id),
                    category.label,
                    self.categories[index].len(),
                )
            }
            PickerPopover::InUse => (
                "toolbar-in-use-popover".to_owned(),
                "In use",
                self.in_use_total,
            ),
        };
        let count_label = if count == 1 {
            "1 part".to_owned()
        } else {
            format!("{count} parts")
        };
        let viewport = f32::from(window.viewport_size().height);
        let list_max = (viewport - PICKER_LIST_WINDOW_RESERVE)
            .clamp(PICKER_ROW_HEIGHT * 2.0, PICKER_LIST_MAX_HEIGHT);
        if let Some(child) = self.follow {
            keep_in_view(&self.scroll, child, px(list_max));
        }
        Popover::new(id)
            .aria_label(title)
            .role(Role::Menu)
            .width(px(PICKER_POPOVER_WIDTH))
            .radius(px(PICKER_POPOVER_RADIUS))
            .padding(px(0.0))
            .offset(point(px(0.0), px(4.0)))
            .on_close(
                cx.listener(move |this, event: &PopoverCloseEvent, window, cx| {
                    this.close(popover, event.reason, window, cx);
                }),
            )
            .child(
                div()
                    .flex_none()
                    .h(px(PICKER_HEADER_HEIGHT))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme::color(t.rule))
                    .child(
                        div()
                            .font_family("Inter")
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::color(t.text_primary))
                            .child(title),
                    )
                    .child(
                        div()
                            .font_family("Inter")
                            .text_size(px(11.0))
                            .text_color(theme::color(t.text_secondary))
                            .child(count_label),
                    ),
            )
            .child(
                div()
                    .id("picker-rows")
                    .debug_selector(|| "picker-rows".to_owned())
                    .flex()
                    .flex_col()
                    .flex_shrink(1.0)
                    .min_h_0()
                    .max_h(px(list_max))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|this, _, _, _| this.follow = None))
                    .py(px(6.0))
                    .children(rows),
            )
    }

    /// The rows of a category popover with its quiet group headings and dividers, plus each
    /// row's child index in the list (for scrolling the highlight into view).
    fn category_rows(&self, index: usize, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let t = theme::theme(cx);
        let mut children: Vec<AnyElement> = Vec::new();
        let mut previous: Option<Option<&'static str>> = None;
        for (row, entry) in self.categories[index].clone().into_iter().enumerate() {
            if previous != Some(entry.group) {
                if previous.is_some() {
                    children.push(
                        div()
                            .flex_none()
                            .mx(px(15.0))
                            .my(px(4.0))
                            .h(px(1.0))
                            .bg(theme::color(t.rule))
                            .into_any_element(),
                    );
                }
                if let Some(group) = entry.group {
                    children.push(
                        div()
                            .flex_none()
                            .px(px(16.0))
                            .pt(px(4.0))
                            .pb(px(4.0))
                            .font_family("Inter")
                            .text_size(px(11.0))
                            .text_color(theme::color(t.text_secondary))
                            .child(group)
                            .into_any_element(),
                    );
                }
                previous = Some(entry.group);
            }
            children.push(self.part_row(
                RowSpec {
                    row,
                    id: format!("picker-place-{}", entry.symbol.0),
                    name: entry.name,
                    label: entry.label.into(),
                    description: entry.description.into(),
                    trailing: None,
                    aria: entry.label.to_owned(),
                    part: PlacePart {
                        symbol: entry.symbol,
                        source: None,
                    },
                },
                cx,
            ));
        }
        children
    }

    /// The list child index of row `row` in the open popover (headings and dividers count).
    fn row_child_index(&self, row: usize) -> usize {
        let Some(PickerPopover::Category(index)) = self.open else {
            return row;
        };
        let mut child = 0;
        let mut previous: Option<Option<&'static str>> = None;
        for (i, entry) in self.categories[index].iter().enumerate() {
            if previous != Some(entry.group) {
                child += usize::from(previous.is_some()) + usize::from(entry.group.is_some());
                previous = Some(entry.group);
            }
            if i == row {
                return child;
            }
            child += 1;
        }
        child
    }

    fn category_trigger(
        &self,
        index: usize,
        category: PlaceCategory,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let popover = PickerPopover::Category(index);
        let entries = &self.categories[index];
        let empty = entries.is_empty();
        let open_here = self.open == Some(popover);
        let tooltip = if empty {
            format!("{} (no parts yet)", category.label)
        } else {
            category.label.to_owned()
        };
        let trigger = ToolbarButton::new(
            format!("toolbar-place-{}", category.id),
            category.icon,
            category.label,
            &self.category_focus[index],
        )
        .placement()
        .tooltip(tooltip, None)
        .expanded(open_here)
        .disabled(empty)
        // Mouse presses toggle on mouse-down below; this handles Enter and Space.
        .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            if matches!(event, ClickEvent::Keyboard(_)) {
                this.toggle(popover, window, cx);
            }
        }));
        let mut wrapper = div().relative().flex_none().child(trigger);
        if !empty {
            wrapper = wrapper.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.press(popover, window, cx);
                }),
            );
        }
        if open_here {
            let rows = self.category_rows(index, cx);
            let panel = self.popover(popover, rows, window, cx);
            wrapper = wrapper.child(panel);
        }
        wrapper
    }

    fn in_use_trigger(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = theme::theme(cx);
        let popover = PickerPopover::InUse;
        let enabled = self.in_use_total > 0;
        let label = in_use_label(self.in_use_total);
        // UQ1/UD20: `text/muted` and Gray `text/secondary` (4.43:1) both fail 4.5:1 on
        // `bg/inset`; use `text/primary`.
        let text_color = active.text_primary;
        let open_here = self.open == Some(popover);
        let focus_visible =
            enabled && self.in_use_focus.is_focused(window) && window.last_input_was_keyboard();
        let in_use_focus = self.in_use_focus.clone().tab_stop(enabled);
        let trigger = div()
            .id("toolbar-in-use")
            .debug_selector(|| "toolbar-in-use".to_owned())
            .role(Role::Button)
            .aria_label(label.clone())
            .aria_expanded(open_here)
            .relative()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .justify_between()
            .w(px(IN_USE_PICKER_WIDTH))
            .h(px(PICKER_HEIGHT))
            .pl(px(11.0))
            .pr(px(9.0))
            .rounded(px(PICKER_RADIUS))
            .bg(theme::color(active.bg_inset))
            .border_1()
            .border_color(theme::color(active.rule))
            .child(
                div()
                    .id("toolbar-in-use-label")
                    .debug_selector(|| "toolbar-in-use-label".to_owned())
                    .font_family("Inter")
                    .text_size(px(12.0))
                    .text_color(theme::color(text_color))
                    .truncate()
                    .child(format!("In use · {}", self.in_use_total)),
            )
            .child(Icon::new("chevron-down").size(px(16.0)).color(
                // UQ1/UD20: `text/muted` on `bg/inset` fails 3.0:1 in Gray; step up to
                // `text/secondary` (4.43:1).
                active.text_secondary,
            ));
        let trigger = no_pointer_focus(trigger).track_focus(&in_use_focus);
        let trigger = if enabled {
            trigger
                .cursor_pointer()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.press(popover, window, cx);
                    }),
                )
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    let key = event.keystroke.key.as_str();
                    if (key == "enter" || key == "space")
                        && !event.is_held
                        && !event.keystroke.modifiers.modified()
                    {
                        cx.stop_propagation();
                        this.toggle(popover, window, cx);
                    }
                }))
        } else {
            trigger.cursor_default().aria_description("unavailable")
        }
        .when(focus_visible, |this| {
            this.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(PICKER_RADIUS))
                    .border_2()
                    .border_color(theme::color(active.focus_ring)),
            )
        });
        let mut wrapper = div().relative().flex_none().child(trigger);
        if open_here {
            let rows: Vec<AnyElement> = self
                .in_use
                .clone()
                .into_iter()
                .enumerate()
                .map(|(row, entry)| {
                    self.part_row(
                        RowSpec {
                            row,
                            id: match &entry.source {
                                Some(source) => format!("picker-in-use-{source}"),
                                None => format!("picker-in-use-{}", entry.symbol.0),
                            },
                            name: entry.name,
                            aria: format!("{}, {} in use", entry.label, entry.count),
                            label: entry.label,
                            description: entry.description,
                            trailing: Some(format!("× {}", entry.count)),
                            part: PlacePart {
                                symbol: entry.symbol,
                                source: entry.source,
                            },
                        },
                        cx,
                    )
                })
                .collect();
            let panel = self.popover(popover, rows, window, cx);
            wrapper = wrapper.child(panel);
        }
        wrapper
    }
}

/// What one dropdown row shows ([`PartPicker::part_row`]).
struct RowSpec {
    /// The row's index among the popover's rows (the keyboard highlight).
    row: usize,
    id: String,
    /// The library symbol's name, for its thumbnail; empty for an unknown symbol.
    name: &'static str,
    label: SharedString,
    description: SharedString,
    /// Right-aligned text: the "In use" count.
    trailing: Option<String>,
    aria: String,
    part: PlacePart,
}

/// Moves a row highlight one step through `rows` rows, wrapping; `None` with no rows.
fn step_highlight(current: Option<usize>, rows: usize, forward: bool) -> Option<usize> {
    if rows == 0 {
        return None;
    }
    Some(match (current, forward) {
        (None, true) => 0,
        (None, false) => rows - 1,
        (Some(row), true) => (row + 1) % rows,
        (Some(row), false) => (row + rows - 1) % rows,
    })
}

impl Render for PartPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        self.theme_observer.theme(cx);
        let bounds = self.bounds.clone();
        let mut strip = div()
            .id("toolbar-place-strip")
            .debug_selector(|| "toolbar-place-strip".to_owned())
            .role(Role::Group)
            .aria_label("Place parts")
            .flex()
            .flex_row()
            .flex_none()
            .items_center();
        for (index, category) in PLACE_CATEGORIES.iter().enumerate() {
            strip = strip.child(self.category_trigger(index, *category, window, cx));
        }
        div()
            .id("part-picker")
            .debug_selector(|| "part-picker".to_owned())
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .w(px(PART_PICKER_WIDTH))
            .h(px(PART_PICKER_HEIGHT))
            .relative()
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .child(strip)
            .child(group_divider("toolbar-divider-in-use", cx))
            .child(self.in_use_trigger(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::{CanvasEdits, ScreenKind};
    use crate::theme::ActiveTheme;
    use gpui::{
        AppContext, KeyUpEvent, Keystroke, Modifiers, StyleRefinement, TestAppContext,
        VisualTestContext, size,
    };
    use omnia_doc::{Orient, Pt};
    use std::cell::RefCell;
    use std::rc::Rc;

    const GRID: i32 = 1_270_000;

    fn ready_state(place: bool) -> CommandState {
        CommandState {
            screen: ScreenKind::Workspace,
            has_document: true,
            tab_count: 1,
            canvas_edits: CanvasEdits {
                place,
                ..CanvasEdits::default()
            },
            ..CommandState::default()
        }
    }

    fn place(doc: &mut Doc, library: &SymbolLibrary, symbol: SymbolId, slot: i32) {
        doc.apply(library.place_command(
            symbol,
            Pt {
                x: slot * 20 * GRID,
                y: 0,
            },
            Orient::IDENTITY,
            format!("X{slot}").into(),
            "v".into(),
        ))
        .expect("place part");
    }

    #[test]
    fn component_strip_catalog_lists_each_non_instrument_symbol_once() {
        let library = SymbolLibrary::builtin();
        for def in library.iter() {
            let rows = SYMBOL_CATALOG
                .iter()
                .filter(|part| part.name == def.name)
                .count();
            let listed = def.class != SymbolClass::Instrument && !browser_only(def);
            assert_eq!(
                rows,
                usize::from(listed),
                "component-strip rows for {}",
                def.name
            );
            // Every symbol has a display name, package variants their base symbol's.
            if def.class != SymbolClass::Instrument {
                assert_ne!(symbol_category(def).1, def.name);
            }
        }
        for part in SYMBOL_CATALOG {
            let name = part.name;
            assert!(
                library.by_name(name).is_some(),
                "{name} is not in the library"
            );
            assert!(
                PLACE_CATEGORIES.iter().any(|c| c.id == part.category),
                "{name}: unknown category {}",
                part.category
            );
            // U6.3: every part has a short description for its second line.
            assert!(
                !part.description.is_empty() && part.description.len() <= 40,
                "{name}: description {:?}",
                part.description
            );
        }
        // Concept E (`design/omnia-5-sources.figcraft`): Ground, then the Independent and
        // Dependent groups, in the board's order.
        let sources: Vec<_> = part_menu(&library)[0]
            .entries
            .iter()
            .map(|e| (e.group, e.label, e.description))
            .collect();
        assert_eq!(
            sources,
            [
                (None, "Ground", "Sets the 0 V reference"),
                (
                    Some("Independent"),
                    "DC voltage",
                    "Maintains a fixed voltage"
                ),
                (Some("Independent"), "AC voltage", "Generates a sine wave"),
                (
                    Some("Independent"),
                    "Pulse voltage",
                    "Repeats high and low levels"
                ),
                (
                    Some("Independent"),
                    "DC current",
                    "Supplies a constant current"
                ),
                (Some("Dependent"), "VCCS", "Voltage-controlled current"),
                (Some("Dependent"), "VCVS", "Voltage-controlled voltage"),
            ]
        );
        let menu = part_menu(&library);
        assert_eq!(menu.len(), PLACE_CATEGORIES.len());
        let listed: usize = menu.iter().map(|group| group.entries.len()).sum();
        assert_eq!(
            listed,
            library
                .iter()
                .filter(|def| def.class != SymbolClass::Instrument && !browser_only(def))
                .count(),
        );
        let basic = &menu[1];
        assert_eq!(basic.category.id, "basic");
        let labels: Vec<_> = basic.entries.iter().map(|e| e.label).collect();
        assert_eq!(
            labels,
            [
                "Resistor",
                "Potentiometer",
                "Capacitor",
                "Inductor",
                "Electrolytic capacitor",
                "Ceramic MLCC capacitor",
                "Ferrite bead",
                "Fuse",
                "Varistor (MOV)",
                "Quartz crystal",
            ]
        );
        let empty: Vec<_> = menu
            .iter()
            .filter(|group| group.entries.is_empty())
            .map(|group| group.category.id)
            .collect();
        assert_eq!(empty, ["mcu"], "every other category has a symbol");
    }

    #[test]
    fn in_use_counts_match_the_document_in_any_insertion_order() {
        let library = SymbolLibrary::builtin();
        let resistor = library.by_name("Resistor-IEEE-Standard").unwrap();
        let capacitor = library.by_name("Capacitor-IEEE-NonPolarized").unwrap();
        let ground = library.by_name("Ground-COM-General").unwrap();
        let order_a = [resistor, capacitor, resistor, ground, resistor, capacitor];
        let mut order_b = order_a;
        order_b.reverse();

        let build = |order: &[SymbolId]| {
            let mut doc = Doc::new();
            for (slot, symbol) in order.iter().enumerate() {
                place(&mut doc, &library, *symbol, slot as i32);
            }
            doc
        };
        let doc_a = build(&order_a);
        let doc_b = build(&order_b);
        let entries = in_use_entries(&doc_a, &library);
        assert_eq!(
            entries,
            in_use_entries(&doc_b, &library),
            "order independent"
        );
        assert_eq!(
            entries,
            [
                InUseEntry {
                    symbol: capacitor,
                    source: None,
                    label: "Capacitor".into(),
                    name: library.get(capacitor).name,
                    description: catalog_part(library.get(capacitor)).1.description.into(),
                    count: 2
                },
                InUseEntry {
                    symbol: ground,
                    source: None,
                    label: "Ground".into(),
                    name: library.get(ground).name,
                    description: catalog_part(library.get(ground)).1.description.into(),
                    count: 1
                },
                InUseEntry {
                    symbol: resistor,
                    source: None,
                    label: "Resistor".into(),
                    name: library.get(resistor).name,
                    description: catalog_part(library.get(resistor)).1.description.into(),
                    count: 3
                },
            ]
        );
        let sum: usize = entries.iter().map(|e| e.count).sum();
        assert_eq!(sum, doc_a.part_count());
        assert!(in_use_entries(&Doc::new(), &library).is_empty());
        assert_eq!(in_use_label(0), "In use · 0 parts");
        assert_eq!(in_use_label(1), "In use · 1 part");
        assert_eq!(in_use_label(11), "In use · 11 parts");
    }

    /// Parts that share a package drawing are different devices: each has its own row, and a row
    /// names the part it places (`PINV3`).
    #[test]
    fn in_use_rows_name_the_catalog_part_not_its_drawing() {
        let library = SymbolLibrary::builtin();
        let catalog = Catalog::builtin();
        let mut doc = Doc::new();
        for (slot, id) in ["ir2104", "lm311", "tc4420", "ir2104", "resistor"]
            .into_iter()
            .enumerate()
        {
            let at = Pt {
                x: slot as i32 * 64 * omnia_doc::PIN_LATTICE_NM,
                y: 0,
            };
            let name = format!("X{slot}").as_str().into();
            let source = format!("omnia:{id}");
            doc.apply(
                catalog
                    .place_command(&source, at, Orient::IDENTITY, name)
                    .unwrap(),
            )
            .unwrap();
        }
        let rows: Vec<_> = in_use_entries(&doc, &library)
            .into_iter()
            .map(|e| (e.label.to_string(), e.source, e.count))
            .collect();
        let row = |label: &str, source: Option<&str>, count| {
            (label.to_owned(), source.map(Arc::from), count)
        };
        assert_eq!(
            rows,
            [
                row("IR2104", Some("omnia:ir2104"), 2),
                row("LM311", Some("omnia:lm311"), 1),
                row("Resistor", None, 1),
                row("TC4420", Some("omnia:tc4420"), 1),
            ]
        );
    }

    struct SiblingView {
        renders: u64,
    }

    impl Render for SiblingView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            div()
                .size_full()
                .bg(theme::color(theme::theme(cx).stage_paper))
        }
    }

    /// Stands in for the `Shell` root: it hosts the key-target router (UQ14) and a focusable
    /// sheet stand-in, focused at setup as the real sheet is.
    struct RootView {
        router: Entity<KeyTargetRouter>,
        picker: Entity<PartPicker>,
        sibling: Entity<SiblingView>,
        sheet_focus: FocusHandle,
        placed: Rc<RefCell<Vec<SymbolId>>>,
        renders: u64,
    }

    impl Render for RootView {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            let placed = self.placed.clone();
            KeyTargetRouter::attach(&self.router, div().key_context("Shell"))
                .size_full()
                .flex()
                .flex_col()
                .bg(theme::color(theme::theme(cx).bg_backdrop))
                .on_action(move |action: &PlacePart, _, _| {
                    placed.borrow_mut().push(action.symbol);
                })
                .child(
                    self.picker.clone().cached(
                        StyleRefinement::default()
                            .flex_none()
                            .w(px(PART_PICKER_WIDTH))
                            .h(px(PART_PICKER_HEIGHT)),
                    ),
                )
                .child(
                    div()
                        .id("sheet-stand-in")
                        .key_context("Sheet")
                        .track_focus(&self.sheet_focus)
                        .flex_1()
                        .w_full()
                        .child(
                            self.sibling
                                .clone()
                                .cached(StyleRefinement::default().size_full()),
                        ),
                )
        }
    }

    struct Harness {
        root: Entity<RootView>,
        picker: Entity<PartPicker>,
        state: Entity<CommandState>,
        sibling: Entity<SiblingView>,
        placed: Rc<RefCell<Vec<SymbolId>>>,
        library: Arc<SymbolLibrary>,
    }

    fn harness(cx: &mut TestAppContext, place: bool) -> (Harness, &mut VisualTestContext) {
        cx.update(ActiveTheme::install);
        let library = SymbolLibrary::builtin();
        let placed = Rc::new(RefCell::new(Vec::new()));
        let in_view = placed.clone();
        let lib = library.clone();
        cx.update(|cx| cx.bind_keys(crate::keymap::default_bindings()));
        let (root, cx) = cx.add_window_view(move |window, cx| {
            let state = cx.new(|_| ready_state(place));
            let picker = cx.new(|cx| PartPicker::new(state, lib, cx));
            let sibling = cx.new(|_| SiblingView { renders: 0 });
            RootView {
                router: KeyTargetRouter::install(window, cx),
                picker,
                sibling,
                sheet_focus: cx.focus_handle(),
                placed: in_view,
                renders: 0,
            }
        });
        cx.simulate_resize(size(px(1440.0), px(900.0)));
        let sheet = cx.update(|_, cx| root.read(cx).sheet_focus.clone());
        cx.update(|window, cx| window.focus(&sheet, cx));
        cx.run_until_parked();
        let (picker, sibling) = cx.update(|_, cx| {
            let view = root.read(cx);
            (view.picker.clone(), view.sibling.clone())
        });
        let state = cx.update(|_, cx| picker.read(cx).state.clone());
        (
            Harness {
                root,
                picker,
                state,
                sibling,
                placed,
                library,
            },
            cx,
        )
    }

    fn open(cx: &mut VisualTestContext, h: &Harness) -> Option<PickerPopover> {
        cx.update(|_, cx| h.picker.read(cx).open_popover())
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let center = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not drawn"))
            .center();
        cx.simulate_click(center, Modifiers::none());
        cx.run_until_parked();
    }

    fn press_key(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
        cx.run_until_parked();
    }

    fn focus_trigger(cx: &mut VisualTestContext, h: &Harness, popover: PickerPopover) {
        let handle = cx.update(|_, cx| h.picker.read(cx).trigger_focus(popover).clone());
        cx.update(|window, cx| window.focus(&handle, cx));
        cx.run_until_parked();
    }

    fn sheet_focused(cx: &mut VisualTestContext, h: &Harness) -> bool {
        let handle = cx.update(|_, cx| h.root.read(cx).sheet_focus.clone());
        cx.update(|window, _| handle.is_focused(window))
    }

    fn trigger_focused(cx: &mut VisualTestContext, h: &Harness, popover: PickerPopover) -> bool {
        let handle = cx.update(|_, cx| h.picker.read(cx).trigger_focus(popover).clone());
        cx.update(|window, _| handle.is_focused(window))
    }

    fn renders(cx: &mut VisualTestContext, h: &Harness) -> (u64, u64, u64) {
        cx.update(|_, cx| {
            (
                h.picker.read(cx).render_count(),
                h.root.read(cx).renders,
                h.sibling.read(cx).renders,
            )
        })
    }

    /// Debug selectors of the trigger and popover of each strip category.
    const SELECTORS: [(&str, &str); 12] = [
        ("toolbar-place-sources", "toolbar-place-sources-popover"),
        ("toolbar-place-basic", "toolbar-place-basic-popover"),
        ("toolbar-place-diodes", "toolbar-place-diodes-popover"),
        (
            "toolbar-place-transistors",
            "toolbar-place-transistors-popover",
        ),
        ("toolbar-place-analog", "toolbar-place-analog-popover"),
        ("toolbar-place-logic", "toolbar-place-logic-popover"),
        ("toolbar-place-mcu", "toolbar-place-mcu-popover"),
        (
            "toolbar-place-indicators",
            "toolbar-place-indicators-popover",
        ),
        ("toolbar-place-power", "toolbar-place-power-popover"),
        ("toolbar-place-misc", "toolbar-place-misc-popover"),
        (
            "toolbar-place-electromech",
            "toolbar-place-electromech-popover",
        ),
        ("toolbar-place-switches", "toolbar-place-switches-popover"),
    ];

    /// Debug selector of a symbol row in a category popover.
    fn row_selector(symbol: SymbolId) -> &'static str {
        static ROWS: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
        let rows = ROWS.get_or_init(|| {
            (0..SymbolLibrary::builtin().len())
                .map(|i| -> &'static str {
                    Box::leak(format!("picker-place-{i}").into_boxed_str())
                })
                .collect()
        });
        rows[symbol.index()]
    }

    #[gpui::test]
    fn each_category_popover_opens_by_mouse_and_lists_its_symbols(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, false);
        let menu = part_menu(&h.library);
        for (index, (trigger, popover)) in SELECTORS.iter().enumerate() {
            let entries = &menu[index].entries;
            click(cx, trigger);
            if entries.is_empty() {
                // An empty category is a disabled button (U4.2).
                assert_eq!(open(cx, &h), None, "{trigger} is empty and must not open");
                assert!(cx.debug_bounds(popover).is_none());
                continue;
            }
            assert_eq!(
                open(cx, &h),
                Some(PickerPopover::Category(index)),
                "{trigger}"
            );
            let panel = cx.debug_bounds(popover).expect(popover);
            let button = cx.debug_bounds(trigger).unwrap();
            assert_eq!(
                panel.origin.x, button.origin.x,
                "{popover} sits under its button"
            );
            assert!(panel.origin.y >= button.origin.y + button.size.height);
            // The popover lists exactly the Place > Part entries, in that order.
            let mut last_y = panel.origin.y;
            for entry in entries {
                let row = cx
                    .debug_bounds(row_selector(entry.symbol))
                    .expect("row drawn");
                assert!(row.origin.y > last_y, "rows in menu order");
                last_y = row.origin.y;
            }
            for symbol in h.library.iter().map(|def| def.id) {
                if !entries.iter().any(|e| e.symbol == symbol) {
                    assert!(cx.debug_bounds(row_selector(symbol)).is_none());
                }
            }
            // A second press on the same button closes it without reopening.
            click(cx, trigger);
            assert_eq!(open(cx, &h), None, "{trigger} second press closes");
            assert!(cx.debug_bounds(popover).is_none());
        }

        // Opening one category while another is open switches to it.
        click(cx, "toolbar-place-basic");
        click(cx, "toolbar-place-analog");
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(4)));
        // Clicking elsewhere closes it; the next press on its button opens it again.
        cx.simulate_click(point(px(700.0), px(600.0)), Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(cx, &h), None);
        click(cx, "toolbar-place-analog");
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(4)));

        // Hover traffic over an open popover and the strip re-renders nothing but the
        // picker's own subtree: the cached sheet stand-in is replayed (UD4, UINV2). Clicks
        // do not refresh either since U1.5 (no press moves focus, UQ14); the pointer test
        // below counts them.
        let sibling_before = renders(cx, &h).2;
        let rows: Vec<_> = menu[4]
            .entries
            .iter()
            .map(|entry| {
                cx.debug_bounds(row_selector(entry.symbol))
                    .unwrap()
                    .center()
            })
            .collect();
        let strip: Vec<_> = SELECTORS
            .iter()
            .map(|(trigger, _)| cx.debug_bounds(trigger).unwrap().center())
            .collect();
        for position in rows.iter().chain(strip.iter()).chain(rows.iter()) {
            cx.simulate_mouse_move(*position, None, Modifiers::none());
            cx.run_until_parked();
        }
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(4)));
        assert_eq!(
            renders(cx, &h).2,
            sibling_before,
            "hover never re-renders the sheet stand-in"
        );
    }

    #[gpui::test]
    fn each_popover_opens_and_closes_by_keyboard(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, false);
        let menu = part_menu(&h.library);
        for (index, group) in menu.iter().enumerate() {
            if group.entries.is_empty() {
                continue;
            }
            let popover = PickerPopover::Category(index);
            focus_trigger(cx, &h, popover);
            press_key(cx, "enter");
            assert_eq!(
                open(cx, &h),
                Some(popover),
                "Enter opens {}",
                group.category.id
            );
            assert!(cx.debug_bounds(SELECTORS[index].1).is_some());
            press_key(cx, "escape");
            assert_eq!(open(cx, &h), None, "Esc closes {}", group.category.id);
            assert!(
                trigger_focused(cx, &h, popover),
                "Esc returns focus to the button"
            );
            press_key(cx, "space");
            assert_eq!(
                open(cx, &h),
                Some(popover),
                "Space opens {}",
                group.category.id
            );
            press_key(cx, "escape");
        }

        // The "In use" picker, once the document has parts.
        let mut doc = Doc::new();
        let resistor = h.library.by_name("Resistor-IEEE-Standard").unwrap();
        place(&mut doc, &h.library, resistor, 0);
        let library = h.library.clone();
        cx.update(|_, cx| {
            h.picker
                .update(cx, |picker, cx| picker.follow_document(&doc, &library, cx))
        });
        cx.run_until_parked();
        focus_trigger(cx, &h, PickerPopover::InUse);
        press_key(cx, "enter");
        assert_eq!(open(cx, &h), Some(PickerPopover::InUse));
        assert!(cx.debug_bounds("toolbar-in-use-popover").is_some());
        press_key(cx, "escape");
        assert_eq!(open(cx, &h), None);
        assert!(trigger_focused(cx, &h, PickerPopover::InUse));
    }

    #[gpui::test]
    fn in_use_picker_lists_the_document_with_counts(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, false);
        // Empty document: "0 parts", disabled, does not open.
        click(cx, "toolbar-in-use");
        assert_eq!(open(cx, &h), None);

        let resistor = h.library.by_name("Resistor-IEEE-Standard").unwrap();
        let opamp = h.library.by_name("IC-COM-OpAmp").unwrap();
        let mut doc = Doc::new();
        for (slot, symbol) in [resistor, opamp, resistor, resistor]
            .into_iter()
            .enumerate()
        {
            place(&mut doc, &h.library, symbol, slot as i32);
        }
        let library = h.library.clone();
        let (picker_before, _, sibling_before) = renders(cx, &h);
        cx.update(|_, cx| {
            h.picker
                .update(cx, |picker, cx| picker.follow_document(&doc, &library, cx))
        });
        cx.run_until_parked();
        let (picker_after, _, sibling_after) = renders(cx, &h);
        assert_eq!(
            picker_after - picker_before,
            1,
            "a count change renders the picker once"
        );
        assert_eq!(
            sibling_after, sibling_before,
            "sheet stand-in never re-renders"
        );
        // Following the same document again changes nothing and renders nothing.
        cx.update(|_, cx| {
            h.picker
                .update(cx, |picker, cx| picker.follow_document(&doc, &library, cx))
        });
        cx.run_until_parked();
        assert_eq!(renders(cx, &h).0, picker_after);

        let (total, entries) = cx.update(|_, cx| {
            let picker = h.picker.read(cx);
            (picker.in_use_total(), picker.in_use().to_vec())
        });
        assert_eq!(total, doc.part_count());
        assert_eq!(entries, in_use_entries(&doc, &h.library));

        click(cx, "toolbar-in-use");
        assert_eq!(open(cx, &h), Some(PickerPopover::InUse));
        let opamp_row = cx.debug_bounds("picker-in-use-3").expect("op-amp row");
        let resistor_row = cx.debug_bounds("picker-in-use-5").expect("resistor row");
        assert!(
            opamp_row.origin.y < resistor_row.origin.y,
            "by name: Op-amp, Resistor"
        );
        assert!(
            cx.debug_bounds("picker-in-use-0").is_none(),
            "no capacitor placed"
        );
        click(cx, "toolbar-in-use");
        assert_eq!(open(cx, &h), None);
    }

    #[gpui::test]
    fn choosing_with_place_off_changes_nothing(cx: &mut TestAppContext) {
        // UINV5: `PlacePart` is enabled by `CanvasEdits::place`, off until U5.2.
        let (h, cx) = harness(cx, false);
        click(cx, "toolbar-place-basic");
        let resistor = h.library.by_name("Resistor-IEEE-Standard").unwrap();
        click(cx, row_selector(resistor));
        assert!(h.placed.borrow().is_empty(), "no PlacePart dispatched");
        assert_eq!(
            open(cx, &h),
            Some(PickerPopover::Category(1)),
            "popover unchanged"
        );
        // Even a direct call re-checks `enabled` first.
        cx.update(|window, cx| {
            h.picker.update(cx, |picker, cx| {
                let part = PlacePart {
                    symbol: resistor,
                    source: None,
                };
                picker.choose(&part, window, cx)
            })
        });
        cx.run_until_parked();
        assert!(h.placed.borrow().is_empty());
    }

    /// U6.3 (`docs/omnia-5-review.md` item 7, concept E): Sources lists its parts under quiet
    /// headings with a symbol, a name and a description; turning descriptions off collapses
    /// every row to one line in the open popover without changing grouping, order, keyboard
    /// navigation or choosing; Esc returns the key target without moving focus; the dropdown
    /// stays inside the window, and navigating or toggling never re-renders the sheet sibling
    /// (UINV2).
    #[gpui::test]
    fn u6_3_concept_e_rows_groups_and_description_toggle(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, true);
        let sources = part_menu(&h.library)[0].entries.clone();
        focus_trigger(cx, &h, PickerPopover::Category(0));
        press_key(cx, "enter");
        let (_, _, sibling_before) = renders(cx, &h);
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(0)));
        let panel = cx.debug_bounds("toolbar-place-sources-popover").unwrap();
        assert_eq!(panel.size.width, px(PICKER_POPOVER_WIDTH));
        assert!(panel.right() <= px(1440.0) && panel.bottom() <= px(900.0));
        let heights = |cx: &mut VisualTestContext| -> Vec<Pixels> {
            sources
                .iter()
                .map(|e| cx.debug_bounds(row_selector(e.symbol)).unwrap().size.height)
                .collect()
        };
        let tops = |cx: &mut VisualTestContext| -> Vec<Pixels> {
            sources
                .iter()
                .map(|e| cx.debug_bounds(row_selector(e.symbol)).unwrap().top())
                .collect()
        };
        assert!(heights(cx).iter().all(|h| *h == px(PICKER_ROW_HEIGHT)));
        let two_line = tops(cx);
        // A heading separates Ground from DC voltage (Independent) and DC current from VCCS
        // (Dependent): those gaps are wider than between rows of one group.
        let gap = |tops: &[Pixels], i: usize| tops[i + 1] - tops[i];
        assert!(gap(&two_line, 0) > gap(&two_line, 1));
        assert!(gap(&two_line, 4) > gap(&two_line, 5));

        // Keyboard to VCCS (row 5), then descriptions off with the popover open.
        for _ in 0..6 {
            press_key(cx, "down");
        }
        assert_eq!(cx.update(|_, cx| h.picker.read(cx).highlighted()), Some(5));
        cx.update(|_, cx| {
            h.picker
                .update(cx, |p, cx| p.set_show_descriptions(false, cx))
        });
        cx.run_until_parked();
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(0)), "stays open");
        assert!(
            heights(cx)
                .iter()
                .all(|h| *h == px(PICKER_ROW_HEIGHT_COMPACT))
        );
        let one_line = tops(cx);
        assert!(one_line.windows(2).all(|w| w[0] < w[1]), "same order");
        assert!(gap(&one_line, 0) > gap(&one_line, 1), "same grouping");
        assert_eq!(
            cx.update(|_, cx| h.picker.read(cx).highlighted()),
            Some(5),
            "same highlight"
        );
        let (_, _, sibling_after) = renders(cx, &h);
        assert_eq!(
            sibling_after, sibling_before,
            "UINV2: navigating and toggling descriptions never re-render the sheet sibling"
        );
        press_key(cx, "enter");
        assert_eq!(*h.placed.borrow(), [sources[5].symbol], "chooses VCCS");
        assert!(trigger_focused(cx, &h, PickerPopover::Category(0)));

        // Back on, and by pointer: the same part places in both modes.
        cx.update(|_, cx| {
            h.picker
                .update(cx, |p, cx| p.set_show_descriptions(true, cx))
        });
        click(cx, "toolbar-place-sources");
        click(cx, row_selector(sources[5].symbol));
        assert_eq!(*h.placed.borrow(), [sources[5].symbol, sources[5].symbol]);

        // Esc returns the key target and leaves focus where it was (UD3, UQ14).
        focus_trigger(cx, &h, PickerPopover::Category(0));
        press_key(cx, "enter");
        press_key(cx, "escape");
        assert_eq!(open(cx, &h), None);
        assert!(trigger_focused(cx, &h, PickerPopover::Category(0)));
        let router = cx.update(|_, cx| h.root.read(cx).router.clone());
        assert_eq!(
            cx.update(|_, cx| router.read(cx).target()),
            KeyTarget::Sheet
        );
    }

    /// U6.3: a short window scrolls the list with the header kept, and the keyboard highlight
    /// scrolls into view.
    #[gpui::test]
    fn u6_3_short_window_scrolls_the_list(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, true);
        cx.simulate_resize(size(px(960.0), px(300.0)));
        cx.run_until_parked();
        focus_trigger(cx, &h, PickerPopover::Category(0));
        press_key(cx, "enter");
        let list = cx.debug_bounds("picker-rows").unwrap();
        assert!(list.size.height <= px(300.0 - 160.0).max(px(PICKER_ROW_HEIGHT * 2.0)));
        let last = part_menu(&h.library)[0].entries.last().unwrap().symbol;
        press_key(cx, "up");
        cx.run_until_parked();
        let row = cx.debug_bounds(row_selector(last)).unwrap();
        let list = cx.debug_bounds("picker-rows").unwrap();
        assert!(
            row.bottom() <= list.bottom() + px(1.0) && row.top() >= list.top(),
            "the highlighted last row is scrolled into view: {row:?} in {list:?}"
        );

        // U6.3 review: closing and reopening a scrolled list starts at the top again.
        press_key(cx, "escape");
        cx.run_until_parked();
        press_key(cx, "enter");
        cx.run_until_parked();
        assert_eq!(cx.update(|_, cx| h.picker.read(cx).highlighted()), None);
        let first = part_menu(&h.library)[0].entries[0].symbol;
        let row = cx.debug_bounds(row_selector(first)).unwrap();
        let list = cx.debug_bounds("picker-rows").unwrap();
        assert!(
            row.top() >= list.top() && row.bottom() <= list.bottom() + px(1.0),
            "a reopened list shows its first row: {row:?} in {list:?}"
        );
    }

    #[gpui::test]
    fn choosing_with_place_on_dispatches_place_part_and_closes(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, true);
        let opamp = h.library.by_name("IC-COM-OpAmp").unwrap();
        click(cx, "toolbar-place-analog");
        click(cx, row_selector(opamp));
        assert_eq!(*h.placed.borrow(), [opamp]);
        assert_eq!(open(cx, &h), None, "choosing closes the popover");

        assert!(
            sheet_focused(cx, &h),
            "pointer choice leaves focus on the sheet"
        );

        // By keyboard: open, Down to the first row, Enter. The rows are highlighted through
        // the key target, so focus stays on the trigger throughout (UQ14).
        let ground = h.library.by_name("Ground-COM-General").unwrap();
        focus_trigger(cx, &h, PickerPopover::Category(0));
        press_key(cx, "enter");
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(0)));
        press_key(cx, "down");
        assert_eq!(cx.update(|_, cx| h.picker.read(cx).highlighted()), Some(0));
        press_key(cx, "enter");
        assert_eq!(*h.placed.borrow(), [opamp, ground]);
        assert_eq!(open(cx, &h), None);
        assert!(trigger_focused(cx, &h, PickerPopover::Category(0)));

        // Tab and Shift+Tab step the rows too (wrapping), and Esc closes.
        focus_trigger(cx, &h, PickerPopover::Category(1));
        press_key(cx, "enter");
        let rows = part_menu(&h.library)[1].entries.len();
        press_key(cx, "tab");
        press_key(cx, "tab");
        assert_eq!(cx.update(|_, cx| h.picker.read(cx).highlighted()), Some(1));
        press_key(cx, "shift-tab");
        press_key(cx, "shift-tab");
        assert_eq!(
            cx.update(|_, cx| h.picker.read(cx).highlighted()),
            Some(rows - 1)
        );
        press_key(cx, "escape");
        assert_eq!(open(cx, &h), None);
        assert!(trigger_focused(cx, &h, PickerPopover::Category(1)));
    }

    #[gpui::test]
    fn picker_renders_only_when_the_place_flag_flips(cx: &mut TestAppContext) {
        let (h, cx) = harness(cx, false);
        type Change = fn(&mut CommandState);
        // Closed: the place flag is not drawn anywhere, so nothing renders.
        // Open: it is drawn on every row, so each flip renders once.
        let steps: [(&str, Option<&'static str>, Change, u64); 9] = [
            ("can_undo", None, |s| s.can_undo = true, 0),
            ("place on, closed", None, |s| s.canvas_edits.place = true, 0),
            (
                "place off, closed",
                None,
                |s| s.canvas_edits.place = false,
                0,
            ),
            (
                "full_screen, open",
                Some("toolbar-place-basic"),
                |s| s.full_screen = true,
                0,
            ),
            (
                "canvas_edits.delete, open",
                None,
                |s| s.canvas_edits.delete = true,
                0,
            ),
            ("place on, open", None, |s| s.canvas_edits.place = true, 1),
            (
                "loading, open (place disabled)",
                None,
                |s| s.loading = true,
                1,
            ),
            ("loading off, open", None, |s| s.loading = false, 1),
            (
                "place on again, open",
                None,
                |s| s.canvas_edits.place = true,
                0,
            ),
        ];
        for (name, open_first, change, expected) in steps {
            if let Some(trigger) = open_first {
                click(cx, trigger);
                assert_eq!(open(cx, &h), Some(PickerPopover::Category(1)));
            }
            let before = renders(cx, &h).0;
            cx.update(|_, cx| {
                h.state.update(cx, |state, cx| {
                    change(state);
                    cx.notify();
                })
            });
            cx.run_until_parked();
            assert_eq!(renders(cx, &h).0 - before, expected, "{name}");
        }
    }

    #[gpui::test]
    fn closing_by_a_second_press_leaves_focus_on_the_button(cx: &mut TestAppContext) {
        // Review of #96: the press that closes a popover through click-outside must leave
        // focus on its Tab-focused button, so Enter reopens it. Since U1.5 no press moves
        // focus at all (UQ14), so the button keeps the focus Tab gave it.
        let (h, cx) = harness(cx, false);
        let mut doc = Doc::new();
        let resistor = h.library.by_name("Resistor-IEEE-Standard").unwrap();
        place(&mut doc, &h.library, resistor, 0);
        let library = h.library.clone();
        cx.update(|_, cx| {
            h.picker
                .update(cx, |picker, cx| picker.follow_document(&doc, &library, cx))
        });
        cx.run_until_parked();
        for (trigger, popover) in [
            ("toolbar-in-use", PickerPopover::InUse),
            ("toolbar-place-basic", PickerPopover::Category(1)),
        ] {
            focus_trigger(cx, &h, popover);
            click(cx, trigger);
            assert_eq!(open(cx, &h), Some(popover), "{trigger} opens");
            click(cx, trigger);
            assert_eq!(open(cx, &h), None, "{trigger} second press closes");
            assert!(trigger_focused(cx, &h, popover), "{trigger} keeps focus");
            press_key(cx, "enter");
            assert_eq!(open(cx, &h), Some(popover), "{trigger}: Enter reopens");
            press_key(cx, "escape");
            assert_eq!(open(cx, &h), None);
        }
    }

    #[gpui::test]
    fn esc_and_tab_reach_an_open_popover_wherever_focus_is(cx: &mut TestAppContext) {
        // Review of #96 asked that a popover never stay open out of Esc's reach. Since U1.5 the
        // open popover is the key target (UQ14): Tab steps its rows instead of leaving it, and
        // Esc closes it whether the sheet, its trigger or another control has focus.
        let (h, cx) = harness(cx, false);
        // Opened by pointer, with the sheet focused.
        click(cx, "toolbar-place-basic");
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(1)));
        assert!(sheet_focused(cx, &h), "the press did not take focus");
        for _ in 0..3 {
            press_key(cx, "tab");
        }
        assert_eq!(
            open(cx, &h),
            Some(PickerPopover::Category(1)),
            "Tab stays inside"
        );
        assert!(
            sheet_focused(cx, &h),
            "Tab moved no focus while the popover is open"
        );
        assert!(cx.debug_bounds("toolbar-place-basic-popover").is_some());
        press_key(cx, "escape");
        assert_eq!(open(cx, &h), None);
        assert!(
            cx.debug_bounds("toolbar-place-basic-popover").is_none(),
            "the panel left the rendered tree"
        );
        assert!(sheet_focused(cx, &h));

        // Opened by keyboard, then focus moves to another control: Esc still closes it.
        focus_trigger(cx, &h, PickerPopover::Category(1));
        press_key(cx, "enter");
        assert_eq!(open(cx, &h), Some(PickerPopover::Category(1)));
        focus_trigger(cx, &h, PickerPopover::Category(0));
        press_key(cx, "escape");
        assert_eq!(open(cx, &h), None);
        assert!(
            cx.debug_bounds("toolbar-place-basic-popover").is_none(),
            "the panel left the rendered tree"
        );
        assert!(trigger_focused(cx, &h, PickerPopover::Category(0)));
    }

    #[gpui::test]
    fn pointer_open_and_dismissal_keep_focus_and_never_render_the_sheet(cx: &mut TestAppContext) {
        // U1.5 done-when: opening and driving the picker by pointer, and closing it by a
        // second press, Esc and click-outside (place flag off, so no row starts placement),
        // with focus on another chrome control, leaves that focus unchanged and the sheet
        // stand-in's shell-caused renders at 0. GPUI's modality refresh (UG17) is counted
        // apart: each switch is made explicitly before the measured step (UQ15).
        let (h, cx) = harness(cx, false);
        let other = PickerPopover::Category(0);
        focus_trigger(cx, &h, other);
        let sibling = h.sibling.clone();
        let sheet = move |cx: &mut VisualTestContext| cx.update(|_, cx| sibling.read(cx).renders);
        let neutral = point(px(700.0), px(600.0));
        let keyboard =
            |cx: &mut VisualTestContext| cx.update(|window, _| window.last_input_was_keyboard());
        // A fresh window is already in mouse modality: this move is no switch, so it must
        // paint nothing (UQ15 credits only real switches).
        assert!(!keyboard(cx));
        let before_move = sheet(cx);
        cx.simulate_mouse_move(neutral, None, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(
            sheet(cx) - before_move,
            0,
            "same-modality move paints nothing"
        );
        let mut modality_paints = 0;
        let mut modality_switches = 0;

        let before = sheet(cx);
        click(cx, "toolbar-place-basic");
        assert_eq!(
            open(cx, &h),
            Some(PickerPopover::Category(1)),
            "pointer open"
        );
        let row = cx
            .debug_bounds(row_selector(
                h.library.by_name("Resistor-IEEE-Standard").unwrap(),
            ))
            .unwrap()
            .center();
        cx.simulate_mouse_move(row, None, Modifiers::none());
        click(
            cx,
            row_selector(h.library.by_name("Resistor-IEEE-Standard").unwrap()),
        );
        assert!(h.placed.borrow().is_empty(), "place flag off: no placement");
        click(cx, "toolbar-place-basic");
        assert_eq!(open(cx, &h), None, "second press closes");
        click(cx, "toolbar-place-analog");
        // Click-outside landing on the sheet: consumed, so the sheet takes no focus.
        cx.simulate_click(neutral, Modifiers::none());
        cx.run_until_parked();
        assert_eq!(open(cx, &h), None, "click-outside closes");
        assert!(trigger_focused(cx, &h, other), "focus unchanged by pointer");
        assert_eq!(
            sheet(cx) - before,
            0,
            "shell-caused sheet renders (pointer)"
        );

        // Esc after pointer input: switch to keyboard first (counted), then measure.
        click(cx, "toolbar-place-basic");
        assert_eq!(sheet(cx) - before, 0, "pointer open: 0 shell renders");
        assert!(!keyboard(cx));
        let before_switch = sheet(cx);
        press_key(cx, "f19");
        assert!(keyboard(cx), "f19 switched to keyboard");
        let switch_paints = sheet(cx) - before_switch;
        assert!(switch_paints <= 1, "one switch: at most one modality paint");
        modality_paints += switch_paints;
        modality_switches += 1;
        let before = sheet(cx);
        press_key(cx, "escape");
        assert_eq!(open(cx, &h), None, "Esc closes");
        assert!(trigger_focused(cx, &h, other), "focus unchanged by Esc");
        assert_eq!(sheet(cx) - before, 0, "shell-caused sheet renders (Esc)");
        assert!(
            modality_paints <= modality_switches,
            "UQ15: {modality_paints} modality paints for {modality_switches} switches"
        );
    }

    #[gpui::test]
    fn in_use_popover_keyboard_open_close_cycles_leave_sheet_paints_at_zero(
        cx: &mut TestAppContext,
    ) {
        // UB2 / UQ14 / UINV2: repeated Enter/Esc cycles on the focused "In use" trigger (matching
        // the `popovers` bench script) keep focus on the trigger and never re-render the sheet.
        let (h, cx) = harness(cx, true);
        let sym = h.library.by_name("Resistor-IEEE-Standard").unwrap();
        let mut doc = Doc::new();
        place(&mut doc, &h.library, sym, 0);
        cx.update(|_, cx| {
            h.picker
                .update(cx, |p, cx| p.follow_document(&doc, &h.library, cx));
        });
        cx.run_until_parked();

        press_key(cx, "f19");
        focus_trigger(cx, &h, PickerPopover::InUse);
        let sibling = h.sibling.clone();
        let sheet_before = cx.update(|_, cx| sibling.read(cx).renders);

        for cycle in 0..10 {
            press_key(cx, "enter");
            assert_eq!(
                open(cx, &h),
                Some(PickerPopover::InUse),
                "cycle {cycle}: Enter must open InUse popover"
            );
            assert!(trigger_focused(cx, &h, PickerPopover::InUse));
            press_key(cx, "escape");
            assert_eq!(
                open(cx, &h),
                None,
                "cycle {cycle}: Esc must close InUse popover"
            );
            assert!(trigger_focused(cx, &h, PickerPopover::InUse));
        }
        assert_eq!(
            cx.update(|_, cx| sibling.read(cx).renders) - sheet_before,
            0,
            "repeated InUse popover cycles must cause 0 sheet paints"
        );
    }
}
