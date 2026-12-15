//! U6.4 — keep file I/O, SPICE parsing and PD10 validation off the UI thread.
use omnia_parts::{Catalog, Deck, DefKind, EntryKind, MemSource, pack_opart};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Debug)]
pub(super) struct Refusal {
    pub file_name: String,
    pub preview: String,
    pub findings: Vec<String>,
}
impl Refusal {
    pub fn new(file_name: impl Into<String>, preview: &str, finding: String) -> Self {
        Self {
            file_name: file_name.into(),
            preview: preview.chars().take(900).collect(),
            findings: vec![finding],
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct EntrySummary {
    pub note: String,
    pub compatible: bool,
}

pub(super) struct Models {
    deck: Deck,
    pub file_name: String,
    pub preview: String,
    license: Option<Value>,
    pub entries: Vec<(EntryKind, String)>,
}
impl Models {
    pub fn read(path: &Path) -> Result<Self, Refusal> {
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("model.lib")
            .to_owned();
        let read = || -> Result<Vec<u8>, String> {
            let file = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            file.take(omnia_parts::spice::MAX_EXTRACTED_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|e| e.to_string())?;
            Ok(bytes)
        };
        let bytes = read().map_err(|e| Refusal::new(&file_name, "", e))?;
        let preview = String::from_utf8_lossy(&bytes)
            .chars()
            .take(900)
            .collect::<String>();
        if bytes.len() > omnia_parts::spice::MAX_EXTRACTED_BYTES {
            return Err(Refusal::new(
                &file_name,
                &preview,
                "PK3: Select a model file up to 2 MiB.".into(),
            ));
        }
        Self::parse_named(file_name.clone(), bytes.clone()).map_err(|error| {
            let mut refusal = Refusal::new(&file_name, &preview, format!("PD10: {error}"));
            // Use the shared screen for every physical line, preserving its line numbers.
            // Deck handles CRLF and an initial BOM before screening, so do the same here.
            let text = String::from_utf8_lossy(&bytes);
            let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
            let findings: Vec<_> = text
                .split('\n')
                .enumerate()
                .filter_map(|(i, line)| {
                    omnia_doc::spice_screen::screen_embedded_line(i + 1, line)
                        .err()
                        .map(|e| format!("PK10: {e}"))
                })
                .collect();
            if !findings.is_empty() {
                refusal.findings = findings;
            }
            refusal
        })
    }
    #[cfg(test)]
    pub fn parse(bytes: Vec<u8>) -> Result<Self, String> {
        Self::parse_named("model.lib".to_owned(), bytes)
    }
    pub fn parse_named(file_name: String, bytes: Vec<u8>) -> Result<Self, String> {
        let text = String::from_utf8_lossy(&bytes);
        let license = text.lines().find_map(|line| {
            let comment = line
                .trim_start_matches('\u{feff}')
                .trim_start()
                .strip_prefix('*')?
                .trim();
            let spdx = comment.strip_prefix("SPDX-License-Identifier:")?.trim();
            (!spdx.is_empty()).then(|| json!({"spdx":spdx,"source":"model.lib"}))
        });
        let preview = text.chars().take(900).collect();
        let mut source = MemSource::new();
        source.insert("model.lib", bytes);
        let deck = Deck::load(&source, "model.lib").map_err(|e| e.to_string())?;
        let mut entries = Vec::new();
        for (kind, entry) in [
            (DefKind::Model, EntryKind::Model),
            (DefKind::Subckt, EntryKind::Subckt),
        ] {
            entries.extend(
                deck.top_level(kind)
                    .into_iter()
                    .map(|name| (entry, name.to_string())),
            );
        }
        if entries.is_empty() {
            return Err("No .model or .subckt definitions found.".into());
        }
        Ok(Self {
            deck,
            file_name,
            entries,
            preview,
            license,
        })
    }
    pub fn describe_entries(&self, symbol: &str, connected_pins: usize) -> Vec<EntrySummary> {
        (0..self.entries.len())
            .map(|i| self.describe_entry(i, symbol, connected_pins))
            .collect()
    }
    pub fn describe_entry(
        &self,
        index: usize,
        symbol: &str,
        connected_pins: usize,
    ) -> EntrySummary {
        match self.select(index, symbol) {
            Ok(model) => {
                let count = model.ports.len();
                let noun = if count == 1 { "terminal" } else { "terminals" };
                if count == connected_pins {
                    EntrySummary {
                        note: format!("{} · {count} {noun}", model.kind_label),
                        compatible: true,
                    }
                } else {
                    EntrySummary {
                        note: format!(
                            "{} · {count} {noun} (needs {connected_pins})",
                            model.kind_label
                        ),
                        compatible: false,
                    }
                }
            }
            Err(error) => {
                let note = if error.contains("Choose a ") && error.contains("model for this symbol")
                {
                    match self.select(index, "") {
                        Ok(model) => format!("{} · incompatible symbol", model.kind_label),
                        Err(_) => "incompatible symbol".to_owned(),
                    }
                } else if error.starts_with("Unsupported .model type") {
                    "unsupported model type".to_owned()
                } else {
                    error
                };
                EntrySummary {
                    note,
                    compatible: false,
                }
            }
        }
    }
    pub fn select(&self, index: usize, symbol: &str) -> Result<Model, String> {
        let (kind, name) = self.entries.get(index).ok_or("Missing model entry.")?;
        let ex = self.deck.extract(name, *kind).map_err(|e| e.to_string())?;
        let (prefix, kind_label, ports) = if let Some(ports) = ex.ports {
            if ports.len() > omnia_doc::part_def::MAX_PINS {
                return Err("The selected subcircuit exceeds the 256-pin part limit.".into());
            }
            (None, "Subcircuit".to_owned(), ports)
        } else {
            // Extraction retains physical lines. Fold header continuations before
            // looking at the name/type, just as the shared deck validator does.
            let mut logical: Vec<String> = Vec::new();
            for raw in ex.text.lines() {
                let line = raw.trim_start();
                if line.is_empty() || line.starts_with('*') {
                    continue;
                }
                let (continued, line) = match line.strip_prefix('+') {
                    Some(body) => (true, body),
                    None => (false, line),
                };
                let code = line
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .split_ascii_whitespace()
                    .take_while(|word| *word != "$" && !word.starts_with("//"))
                    .collect::<Vec<_>>()
                    .join(" ");
                if continued {
                    if let Some(previous) = logical.last_mut() {
                        previous.push(' ');
                        previous.push_str(&code);
                    }
                } else if !code.is_empty() {
                    logical.push(code);
                }
            }
            let device = logical
                .iter()
                .find_map(|line| {
                    let mut words = line.split_ascii_whitespace();
                    (words.next()?.eq_ignore_ascii_case(".model")
                        && words.next()?.eq_ignore_ascii_case(name))
                    .then(|| {
                        words
                            .next()
                            .unwrap_or_default()
                            .split('(')
                            .next()
                            .unwrap_or_default()
                            .to_ascii_uppercase()
                    })
                })
                .unwrap_or_default();
            // A three-pin match alone cannot distinguish opposite transistor polarities.
            if let Some(polarity) = symbol.strip_prefix("Transistor-COM-BJT-")
                && device != polarity
            {
                return Err(format!(
                    "Choose a {polarity} model for this symbol or select a different symbol."
                ));
            }
            let (prefix, labels) = match device.as_str() {
                "NPN" | "PNP" => ("Q", "Collector Base Emitter"),
                "D" => ("D", "Anode Cathode"),
                "NMOS" | "PMOS" => ("M", "Drain Gate Source Bulk"),
                "NJF" | "PJF" => ("J", "Drain Gate Source"),
                "SW" => ("S", "Positive Negative Control+ Control-"),
                _ => {
                    return Err(format!(
                        "Unsupported .model type {device}. Choose another entry or a .subckt."
                    ));
                }
            };
            (
                Some(prefix),
                if device == "D" {
                    "Diode".to_owned()
                } else {
                    device
                },
                labels.split_whitespace().map(str::to_owned).collect(),
            )
        };
        Ok(Model {
            file_name: self.file_name.clone(),
            entry: ex.entry,
            kind_label,
            prefix,
            ports,
            text: ex.text.into(),
            license: self.license.clone(),
            supply: None,
        })
    }
}

/// Bundled supply metadata, indexed by model terminal position (PD5).
pub(super) struct Supply {
    pub terminals: [usize; 2],
    pub implicit: Option<(omnia_doc::FiniteF64, omnia_doc::FiniteF64)>,
}

pub(super) struct Model {
    pub file_name: String,
    pub entry: String,
    pub kind_label: String,
    pub prefix: Option<&'static str>,
    pub ports: Vec<String>,
    pub text: Arc<str>,
    pub license: Option<Value>,
    pub supply: Option<Supply>,
}
impl Model {
    pub fn binding(&self, order: &[usize], pins: &[Value]) -> Result<Value, String> {
        if self.ports.len() != order.len()
            || order.len() != pins.iter().filter(|p| p["role"] != "no_connect").count()
        {
            return Err(format!(
                "{} needs {} connected pins. Check the pin roles.",
                self.entry,
                self.ports.len()
            ));
        }
        let mut numbers = Vec::new();
        for (i, &index) in order.iter().enumerate() {
            let pin = pins.get(index).ok_or("Select a pin for each terminal.")?;
            if pin["role"] == "no_connect" {
                return Err("Choose a connected pin for every terminal.".into());
            }
            if let Some(other) = order[..i].iter().position(|&n| n == index) {
                return Err(format!(
                    "Pin {} is already assigned to {}.",
                    pin["number"].as_str().unwrap_or_default(),
                    self.ports[other],
                ));
            }
            numbers.push(&pin["number"]);
        }
        let mut sim = json!({"kind":"subckt","file":"model.lib","entry":self.entry,"pins":numbers});
        if let Some(prefix) = self.prefix {
            sim["kind"] = json!("model");
            sim["spice_prefix"] = json!(prefix);
        }
        if let Some(supply) = &self.supply {
            let [positive, negative] = supply.terminals;
            let pos = *order
                .get(positive)
                .ok_or("Map the positive supply terminal.")?;
            let neg = *order
                .get(negative)
                .ok_or("Map the negative supply terminal.")?;
            if ![pos, neg]
                .iter()
                .all(|&i| order.contains(&i) && pins[i]["role"] == "power")
            {
                return Err(
                    "The pins mapped to the bundled model supply terminals must have the power role."
                        .into(),
                );
            }
            let mut value = json!({"pins":[pins[pos]["number"],pins[neg]["number"]]});
            if let Some((pos, neg)) = supply.implicit {
                value["implicit"] = json!([pos.get().to_string(), neg.get().to_string()]);
            }
            sim["supply"] = value;
        }
        Ok(sim)
    }
}

pub(super) struct Draft {
    pub manifest: Value,
    pub spice: Option<Arc<str>>,
}
impl Draft {
    pub fn prepare(self) -> Result<Vec<u8>, String> {
        let text = toml::to_string(&self.manifest).map_err(|e| e.to_string())?;
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let source = dir.path().join("source");
        fs::create_dir(&source).map_err(|e| e.to_string())?;
        fs::write(source.join("part.toml"), text).map_err(|e| e.to_string())?;
        if let Some(deck) = self.spice {
            fs::write(source.join("model.lib"), deck.as_bytes()).map_err(|e| e.to_string())?;
        }
        let output = dir.path().join("preview.opart");
        pack_opart(&source, &output).map_err(|e| e.to_string())?;
        let mut catalog = Catalog::builtin();
        catalog.mount_opart(&output).map_err(|e| e.to_string())?;
        fs::read(output).map_err(|e| e.to_string())
    }
}

/// Publish exactly the bytes reviewed, without replacing a file on an inferred extension.
pub(super) fn save(mut path: PathBuf, bytes: &[u8]) -> Result<PathBuf, String> {
    if path.extension().is_none() {
        path.set_extension("opart");
    }
    if path.extension().and_then(|s| s.to_str()) != Some("opart") {
        return Err("Use the .opart file extension.".into());
    }
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a folder.")?)
        .map_err(|e| e.to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.persist_noclobber(&path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            "That name is already taken. Choose a different file name.".to_owned()
        } else {
            e.error.to_string()
        }
    })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pd5_subcircuit_ports_use_explicit_order() {
        let models =
            Models::parse(b".model D1 D\n.subckt BUF out in\nR1 in out 1k\n.ends BUF\n".to_vec())
                .unwrap();
        assert_eq!(models.entries.len(), 2);
        let model = models.select(1, "buffer").unwrap();
        assert_eq!(model.ports, ["out", "in"]);
        let pins = [
            json!({"number":"A","role":"input"}),
            json!({"number":"B","role":"output"}),
        ];
        assert_eq!(
            model.binding(&[1, 0], &pins).unwrap()["pins"],
            json!(["B", "A"])
        );
        assert!(model.binding(&[0, 0], &pins).is_err());
    }
    #[test]
    fn pd5_bjt_polarity_is_checked_before_mapping() {
        let models = Models::parse(b".model EXAMPLE PNP(BF=100)\n".to_vec()).unwrap();
        assert!(models.select(0, "Transistor-COM-BJT-NPN").is_err());
        assert!(models.select(0, "Transistor-COM-BJT-PNP").is_ok());
    }

    #[test]
    fn pk10_dangerous_or_missing_dependencies_cannot_be_imported() {
        for text in [
            ".control\nshell whoami\n.endc\n.model D1 D",
            ".include other.lib\n.model D1 D",
        ] {
            assert!(Models::parse(text.as_bytes().to_vec()).is_err());
        }
    }
    #[test]
    fn pd2_export_never_overwrites_an_existing_archive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample");
        let file = save(path.clone(), b"first").unwrap();
        assert!(
            save(path, b"second")
                .unwrap_err()
                .contains("name is already taken")
        );
        assert_eq!(fs::read(file).unwrap(), b"first");
    }
    #[test]
    fn uq20_unstated_license_is_absent() {
        let model = Models::parse(b".model D1 D\n".to_vec())
            .unwrap()
            .select(0, "diode")
            .unwrap();
        assert!(model.license.is_none());
    }
    #[test]
    fn pk10_refusal_lists_physical_lines_and_pk3_limits_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("model.lib");
        fs::write(&file, "* comment\n.control\nshell forbidden\n.endc\n").unwrap();
        let refusal = Models::read(&file).err().unwrap();
        assert_eq!(refusal.findings.len(), 3);
        assert!(refusal.findings[0].contains("line 2"));
        fs::write(&file, vec![b'*'; 2 * 1024 * 1024 + 1]).unwrap();
        assert!(Models::read(&file).err().unwrap().findings[0].contains("PK3"));
    }
    #[test]
    fn u6_4_pd10_model_header_accepts_continuations() {
        for text in [
            ".model Q1\n+ NPN(BF=100)\n",
            ".model\n+ Q1\n+ NPN(BF=100)\n",
        ] {
            let model = Models::parse(text.as_bytes().to_vec())
                .unwrap()
                .select(0, "Transistor-COM-BJT-NPN")
                .unwrap();
            assert_eq!(model.prefix, Some("Q"));
            assert_eq!(model.ports, ["Collector", "Base", "Emitter"]);
        }
    }
}
