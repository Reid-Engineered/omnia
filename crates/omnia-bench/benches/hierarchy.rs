//! U8.3: the UI-thread cost of the Toolbox Hierarchy after one edit of a `10k` sheet (UD24).
//!
//! Each case times what the workspace does on a document change: the next [`HierarchyView`]
//! (which reads the document and sorts its parts when they changed) and `set_view` (which
//! rebuilds the row list). Every category is expanded, the longest list there is. Drawing is not
//! timed: only the rows in view are drawn. Runs without a window and ends by itself:
//!
//! `cargo bench -p omnia-bench --bench hierarchy [-- <samples.csv>]`

use std::{fmt::Write as _, time::Instant};

use gpui::{App, AppContext as _};
use omnia_app::panels::hierarchy::{DesignLine, HierarchyPane, RowKey};
use omnia_bench::generate::{StressSheet, generate};
use omnia_doc::{Command, Doc, ItemId, Label, PartId, Pt, TextField};
use omnia_symbols::SymbolLibrary;

const WARMUP: usize = 20;
const SAMPLES: usize = 200;
const DESIGN: u64 = 1;

/// The `n`-th edit, touching `part` or the wire end `at`.
type Edit = fn(PartId, Pt, usize) -> Command;

const CASES: [(&str, Edit); 2] = [
    ("rename one part", |part, _, n| Command::SetText {
        item: ItemId::Part(part),
        field: TextField::Designator,
        text: format!("Z{}", n % 2).into(),
    }),
    ("add a net label", |_, at, n| {
        Command::AddLabel(Label {
            at,
            text: format!("net{n}").into(),
        })
    }),
];

fn feed(
    pane: &mut HierarchyPane,
    doc: &Doc,
    library: &SymbolLibrary,
    cx: &mut gpui::Context<HierarchyPane>,
) {
    let designs = vec![DesignLine {
        id: DESIGN,
        name: "10k".into(),
        count: Some(doc.part_count().to_string().into()),
    }];
    let view = pane.view().next(designs, Some(0), Some(doc), None, library);
    pane.set_view(view, cx);
}

fn run(csv: Option<&str>, cx: &mut App) {
    let library = SymbolLibrary::builtin();
    let mut samples = String::from("case,sample,ms\n");
    for (name, edit) in CASES {
        let mut doc = generate(StressSheet::Parts10k, 1);
        let part = doc.parts().nth(5_000).expect("a 10k sheet").0;
        let at = doc.wires().next().expect("a wired sheet").1.a;
        let pane = cx.new(HierarchyPane::new);
        pane.update(cx, |pane, cx| {
            feed(pane, &doc, &library, cx);
            let categories: Vec<RowKey> = pane
                .visible_rows()
                .iter()
                .map(|row| row.key)
                .filter(|key| matches!(key, RowKey::Category(..)))
                .collect();
            for category in categories {
                pane.set_expanded(category, true, cx);
            }
            assert!(pane.row_count() > doc.part_count());
        });
        let mut times = Vec::with_capacity(SAMPLES);
        for n in 0..WARMUP + SAMPLES {
            doc.apply(edit(part, at, n)).expect("the edit applies");
            let start = Instant::now();
            pane.update(cx, |pane, cx| feed(pane, &doc, &library, cx));
            let ms = start.elapsed().as_secs_f64() * 1e3;
            if n >= WARMUP {
                writeln!(samples, "{name},{},{ms:.4}", n - WARMUP).expect("write to a string");
                times.push(ms);
            }
        }
        times.sort_by(f64::total_cmp);
        println!(
            "{name}: median {:.3} ms, p99 {:.3} ms, max {:.3} ms ({SAMPLES} samples)",
            times[SAMPLES / 2],
            times[SAMPLES * 99 / 100 - 1],
            times[SAMPLES - 1],
        );
    }
    if let Some(path) = csv {
        std::fs::write(path, samples).expect("write the samples");
    }
}

fn main() {
    let csv = std::env::args().skip(1).find(|arg| !arg.starts_with('-'));
    gpui_platform::application().run(move |cx: &mut App| {
        run(csv.as_deref(), cx);
        cx.quit();
    });
}
