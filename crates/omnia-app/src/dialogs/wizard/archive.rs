//! U6.4 — keep file I/O, SPICE parsing and PD10 validation off the UI thread.
use omnia_parts::{Catalog, Deck, DefKind, EntryKind, MemSource, pack_opart};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct Models {
    deck: Deck,
    pub entries: Vec<(EntryKind, String)>,
}
impl Models {
    pub fn read(path: &Path) -> Result<Self, String> {
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        const LIMIT: u64 = omnia_parts::spice::MAX_EXTRACTED_BYTES as u64;
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > LIMIT {
            return Err("Select a model file up to 2 MiB.".into());
        }
        Self::parse(bytes)
    }
    pub fn parse(bytes: Vec<u8>) -> Result<Self, String> {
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
        Ok(Self { deck, entries })
    }
    pub fn select(&self, index: usize, symbol: &str) -> Result<Model, String> {
        let (kind, name) = &self.entries[index];
        let ex = self.deck.extract(name, *kind).map_err(|e| e.to_string())?;
        let (prefix, ports) = if let Some(ports) = ex.ports {
            if ports.len() > omnia_doc::part_def::MAX_PINS {
                return Err("The selected subcircuit exceeds the 256-pin part limit.".into());
            }
            (None, ports)
        } else {
            let device = ex
                .text
                .lines()
                .filter_map(|line| {
                    let mut words = line.split_ascii_whitespace();
                    if words.next()?.eq_ignore_ascii_case(".model")
                        && words.next()?.eq_ignore_ascii_case(name)
                    {
                        words.next()?.split('(').next()
                    } else {
                        None
                    }
                })
                .next()
                .unwrap_or("")
                .to_ascii_uppercase();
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
                labels.split_whitespace().map(str::to_owned).collect(),
            )
        };
        Ok(Model {
            entry: ex.entry,
            prefix,
            ports,
            text: ex.text.into(),
        })
    }
}

pub(super) struct Model {
    pub entry: String,
    pub prefix: Option<&'static str>,
    pub ports: Vec<String>,
    pub text: Arc<str>,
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
                    "Pin {} is already assigned to {}. Choose another pin for {}.",
                    pin["number"].as_str().unwrap_or_default(),
                    self.ports[other],
                    self.ports[i]
                ));
            }
            numbers.push(&pin["number"]);
        }
        let mut sim = json!({"kind":"subckt","file":"model.lib","entry":self.entry,"pins":numbers});
        if let Some(prefix) = self.prefix {
            sim["kind"] = json!("model");
            sim["spice_prefix"] = json!(prefix);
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
    file.persist_noclobber(&path)
        .map_err(|e| e.error.to_string())?;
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
        assert!(save(path, b"second").is_err());
        assert_eq!(fs::read(file).unwrap(), b"first");
    }
}
