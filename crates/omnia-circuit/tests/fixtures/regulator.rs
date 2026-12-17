// Included only by rails.rs tests: uses that module's definition helper and imports to
// share symbol geometry and placement conventions without a separate fixture crate.
// PD4/PD8 test-only regulator: explicit named input/output, no library addition.
fn regulator(symbols: &SymbolLibrary) -> Arc<EmbeddedPartDef> {
    let mut def = definition(symbols, "IC-COM-OpAmp");
    def.name = Arc::from("Generic regulator");
    def.category = Arc::from("Regulators");
    for pin in &mut def.pins {
        let (name, role) = match pin.number.as_ref() {
            "3" => ("vin", PinRole::Input),
            "1" => ("vout", PinRole::Output),
            "4" => ("gnd", PinRole::Ground),
            _ => ("unused", PinRole::NoConnect),
        };
        pin.name = Arc::from(name);
        pin.role = role;
    }
    Arc::new(def)
}
