// Design Toolbox variations: writes the native FigCraft command script for
// design/omnia-toolbox-variations.figcraft. Run from design/:
//   node build-toolbox-variations.mjs
//   figcraft-cli run --out omnia-toolbox-variations.figcraft toolbox-variations.json
//
// Three ways to put the project tree and layer visibility into the Toolbox
// dock, beside the part inspector. Every frame is 260 x 718 and uses the
// Omnia Theme token values; the Gray set repeats the Graphite set.
import { writeFileSync } from "node:fs";
import { tablerD } from "./symbols.mjs";

const SANS = "Inter";
const MONO = "Source Code Pro";
const HEAD = "Chakra Petch";

const BOARD_BG = "#0B0B0C";
const CARD_BG = "#0F0F10";
const WHITE = "#F2F2F2";
const SECONDARY = "#A1A1A6";
const MUTED = "#6E6E73";
const MINT = "#5FD4A4";
const RULE = "#FFFFFF14";

// Theme token values from design/omnia.figcraft (Graphite and Gray).
const THEMES = {
  Graphite: {
    name: "Graphite",
    panel: "#161617",
    inset: "#0F0F10",
    raised: "#2A2A2D",
    text: "#F2F2F2",
    secondary: "#A1A1A6",
    muted: "#6E6E73",
    rule: "#FFFFFF14",
    mint: "#5FD4A4",
    onPrimary: "#111112",
  },
  Gray: {
    name: "Gray",
    panel: "#D3D3D3",
    inset: "#C8C8C8",
    raised: "#E9ECEA",
    text: "#1D1D1F",
    secondary: "#55555A",
    muted: "#7E7E83",
    rule: "#00000014",
    mint: "#2F8A66",
    onPrimary: "#FFFFFF",
  },
};

const VARIANTS = [
  {
    key: "A",
    name: "Three tabs",
    sub: "Inspector · Project · Visibility",
    note: "Project and Visibility keep their full panel height, as in the reference. More modes; moving between them costs a click.",
  },
  {
    key: "B",
    name: "Two tabs",
    sub: "Inspector · Design (Project + Visibility)",
    note: "Design carries the project tree and Visibility in one scroll. Fewer modes; the tree and the layer list share the height.",
  },
  {
    key: "C",
    name: "No tabs",
    sub: "Project · Visibility · Inspector sections",
    note: "Project, Visibility and Inspector stack as collapsible sections. The inspector collapses to the selected part.",
  },
];

// ---------- command builder ----------
const cmds = [];
let next = 0;
const id = () => `T${next++}`;
const ref = (a) => ({ $ref: a });
const push = (command, params, as) => {
  const c = { command, params };
  if (as) c.as = as;
  cmds.push(c);
  return as;
};

const frame = (parent, name, x, y, w, h, props = {}) =>
  push(
    "frame.create",
    { parent: parent ? ref(parent) : undefined, name, x, y, width: w, height: h, select: false, props: { fill: "none", clip: true, ...props } },
    id(),
  );
const rect = (parent, name, x, y, w, h, props = {}) =>
  push("node.create", { type: "rectangle", parent: ref(parent), name, x, y, width: w, height: h, select: false, props }, id());
const ell = (parent, name, x, y, w, h, props = {}) =>
  push("node.create", { type: "ellipse", parent: ref(parent), name, x, y, width: w, height: h, select: false, props }, id());
const text = (parent, s, x, y, o = {}) => {
  const props = {
    fontFamily: o.font || SANS,
    fontStyle: o.style || "Regular",
    fontSize: o.size || 12,
    fill: o.color || WHITE,
  };
  if (o.lh !== undefined) props.lineHeight = o.lh;
  if (o.tracking !== undefined) props.letterSpacing = o.tracking;
  if (o.align) props.textAlign = o.align;
  const p = { parent: parent ? ref(parent) : undefined, text: s, x, y, select: false, props };
  if (o.w !== undefined) p.width = o.w;
  return push("text.create", p, id());
};
const rtext = (parent, s, right, y, o = {}) => {
  const w = o.w || 300;
  return text(parent, s, right - w, y, { ...o, w, align: "right" });
};
const icon = (parent, name, iconName, x, y, color, sw = 1.4, size = 16) =>
  push(
    "vector.create",
    {
      parent: ref(parent),
      name,
      path: tablerD(iconName, x, y, size),
      x: 0,
      y: 0,
      select: false,
      props: { fill: "none", stroke: color, strokeWeight: sw, strokeCap: "round", strokeJoin: "round" },
    },
    id(),
  );

const vector = (parent, name, path, x, y, props = {}) =>
  push("vector.create", { parent: ref(parent), name, path, x, y, select: false, props: { fill: "none", ...props } }, id());

// ---------- panel pieces ----------
const panelHeader = (panel, t) => {
  text(panel, "Toolbox", 16, 13, { font: HEAD, style: "SemiBold", size: 15, color: t.text });
  const key = frame(panel, "Shortcut", 211, 12, 33, 20, { fill: t.inset, cornerRadius: 5 });
  text(key, "⌘1", 7, 3, { font: MONO, style: "Medium", size: 11, color: t.secondary });
  rect(panel, "Divider", 16, 44, 228, 1, { fill: t.rule });
};

const tabs = (panel, y, labels, active, t) => {
  const bar = frame(panel, "Tabs", 16, y, 228, 28, { fill: t.inset, cornerRadius: 8 });
  const w = (228 - 6) / labels.length;
  rect(bar, "Active tab", 3 + active * w, 3, w, 22, { fill: t.raised, cornerRadius: 6 });
  labels.forEach((label, i) => {
    text(bar, label, 3 + i * w, 6, {
      size: 12,
      style: i === active ? "SemiBold" : "Medium",
      color: i === active ? t.text : t.secondary,
      w,
      align: "center",
    });
  });
};

const tree = (parent, x, y, t) => {
  const f = frame(parent, "Project tree", x, y, 228, 210, { fill: "none", clip: false });
  // row 2, the current sheet, is selected
  rect(f, "Selected sheet", 0, 60, 228, 30, { fill: t.raised, cornerRadius: 6 });

  // project row
  icon(f, "Project expanded", "chevron-down", 0, 8, t.secondary, 1.4, 14);
  icon(f, "Project folder", "folder-open", 18, 7, t.secondary, 1.4, 16);
  text(f, "Oscillator studies", 40, 7, { size: 12.5, style: "SemiBold", color: t.text });
  text(f, "4", 188, 8, { font: MONO, size: 10.5, color: t.muted, w: 40, align: "right" });

  // active design, expanded
  icon(f, "Design expanded", "chevron-down", 14, 38, t.secondary, 1.4, 14);
  icon(f, "Design file", "file", 32, 37, t.secondary, 1.4, 16);
  text(f, "Wien oscillator", 54, 37, { size: 12.5, style: "Medium", color: t.text });
  ell(f, "Active design", 216, 42, 6, 6, { fill: t.mint });

  // sheet and instruments under the active design
  icon(f, "Sheet icon", "components", 48, 67, t.secondary, 1.4, 16);
  text(f, "Sheet 1", 70, 67, { size: 12.5, style: "Medium", color: t.text });
  text(f, "15", 188, 68, { font: MONO, size: 10.5, color: t.muted, w: 40, align: "right" });

  icon(f, "Instruments icon", "gauge", 48, 97, t.secondary, 1.4, 16);
  text(f, "Instruments", 70, 97, { size: 12.5, color: t.secondary });
  text(f, "1", 188, 98, { font: MONO, size: 10.5, color: t.muted, w: 40, align: "right" });

  // other designs in the project
  for (const [name, ry] of [["Wien bridge", 120], ["Phase-shift", 150], ["Colpitts", 180]]) {
    icon(f, "Design collapsed", "chevron-right", 14, ry + 8, t.secondary, 1.4, 14);
    icon(f, "Design file", "file", 32, ry + 7, t.secondary, 1.4, 16);
    text(f, name, 54, ry + 7, { size: 12.5, color: t.secondary });
  }
};

const LAYER_GROUPS = [
  ["SCHEMATIC", [["Designators", true], ["Values", true], ["Net names", true], ["Pin numbers", false]]],
  ["OVERLAYS", [["ERC marks", true], ["Probes", true], ["Notes", false]]],
  ["CANVAS", [["Grid", true]]],
];

const layerRow = (parent, y, label, on, t) => {
  if (on) {
    rect(parent, `checkbox ${label} on`, 16, y + 7, 14, 14, { fill: t.text, cornerRadius: 4 });
    icon(parent, `check ${label}`, "check", 18, y + 9, t.onPrimary, 1.8, 10);
  } else {
    rect(parent, `checkbox ${label} off`, 16, y + 7, 14, 14, { fill: t.inset, stroke: t.rule, strokeWeight: 1, cornerRadius: 4 });
  }
  text(parent, label, 38, y + 6, { size: 12.5, style: "Medium", color: on ? t.text : t.secondary });
};

const visibility = (parent, y, t) => {
  let cy = y;
  for (const [title, rows] of LAYER_GROUPS) {
    text(parent, title, 16, cy, { font: MONO, style: "SemiBold", size: 10, color: t.muted, tracking: 0.5 });
    cy += 18;
    for (const [label, on] of rows) {
      layerRow(parent, cy, label, on, t);
      cy += 28;
    }
    cy += 10;
  }
  return cy;
};

const disclosureTitle = (parent, s, y, t, expanded, summary) => {
  icon(parent, `Disclosure ${s}`, expanded ? "chevron-down" : "chevron-right", 16, y + 3, t.secondary, 1.4, 14);
  text(parent, s, 36, y, { font: HEAD, style: "SemiBold", size: 14, color: t.text });
  if (summary) text(parent, summary, 130, y + 2, { size: 11.5, color: t.secondary, w: 94, align: "right" });
};

const projectContent = (p, t) => {
  const search = frame(p, "Search project", 16, 96, 228, 32, { fill: t.inset, cornerRadius: 7, stroke: t.rule, strokeWeight: 1 });
  icon(search, "Search", "search", 11, 8, t.muted, 1.4, 16);
  text(search, "Search project", 32, 9, { size: 12, color: t.muted });

  tree(p, 16, 144, t);

  rect(p, "Divider", 16, 370, 228, 1, { fill: t.rule });
  text(p, "Sheet", 16, 384, { font: HEAD, style: "SemiBold", size: 14, color: t.text });

  const card = frame(p, "Sheet details", 16, 408, 228, 170, {
    fill: t.inset,
    cornerRadius: 10,
    stroke: t.rule,
    strokeWeight: 1,
  });
  text(card, "Sheet 1", 14, 14, { size: 14, style: "SemiBold", color: t.text });
  text(card, "schematic", 14, 36, { size: 11.5, color: t.secondary });
  rect(card, "Divider", 14, 60, 200, 1, { fill: t.rule });
  [["PARTS", "15"], ["NETS", "9"], ["INSTRUMENTS", "1"]].forEach(([label, value], i) => {
    const sx = 14 + i * 68;
    text(card, label, sx, 72, { font: MONO, style: "SemiBold", size: 9, color: t.muted, tracking: 0.3 });
    text(card, value, sx, 88, { font: MONO, style: "SemiBold", size: 13, color: t.text });
  });
  rect(card, "Divider", 14, 116, 200, 1, { fill: t.rule });
  text(card, "FILE", 14, 130, { font: MONO, style: "SemiBold", size: 9, color: t.muted, tracking: 0.3 });
  text(card, "wien-oscillator.omnia", 14, 146, { font: MONO, size: 10.5, color: t.secondary });
};

const inspectorContent = (p, t) => {
  const symbol = frame(p, "Symbol", 16, 100, 52, 52, { fill: t.raised, cornerRadius: 10, stroke: t.rule, strokeWeight: 1 });
  vector(symbol, "Resistor", "M0 7 L6 7 L9 0 L14 14 L19 0 L24 14 L29 0 L32 7 L38 7", 7, 19, {
    stroke: t.text,
    strokeWeight: 1.5,
    strokeCap: "round",
    strokeJoin: "round",
  });
  text(p, "R1", 80, 101, { font: MONO, style: "SemiBold", size: 11.5, color: t.secondary });
  text(p, "Resistor", 80, 121, { size: 14, style: "SemiBold", color: t.text });
  text(p, "primitive · resistor", 16, 166, { font: MONO, style: "Medium", size: 11, color: t.secondary });
  rect(p, "Divider", 16, 199, 228, 1, { fill: t.rule });

  text(p, "Designator", 16, 222, { size: 12, style: "Medium", color: t.text });
  const designator = frame(p, "Designator field", 120, 213, 124, 34, { fill: t.inset, cornerRadius: 7, stroke: t.rule, strokeWeight: 1 });
  text(designator, "R1", 12, 9, { font: MONO, style: "SemiBold", size: 11.5, color: t.text });
  rect(p, "Divider", 16, 263, 228, 1, { fill: t.rule });

  text(p, "Parameters", 16, 282, { font: HEAD, style: "SemiBold", size: 14, color: t.text });
  text(p, "Resistance", 16, 316, { size: 12, style: "Medium", color: t.text });
  text(p, "Reset", 211, 316, { size: 11, style: "Medium", color: t.text });
  icon(p, "Restore default", "rotate-clockwise", 195, 318, t.text, 1.4, 10);
  const resistance = frame(p, "Resistance input", 16, 338, 228, 36, { fill: t.inset, cornerRadius: 7, stroke: t.rule, strokeWeight: 1 });
  text(resistance, "4.7k", 12, 10, { font: MONO, style: "SemiBold", size: 11.5, color: t.text });
  text(resistance, "Ω", 208, 10, { font: MONO, style: "Medium", size: 11.5, color: t.secondary });

  text(p, "Linear tempco", 16, 394, { size: 12, style: "Medium", color: t.text });
  const tempco = frame(p, "Linear tempco input", 16, 416, 228, 36, { fill: t.inset, cornerRadius: 7, stroke: t.rule, strokeWeight: 1 });
  text(tempco, "0", 12, 10, { font: MONO, style: "SemiBold", size: 11.5, color: t.text });
  text(tempco, "1/K", 193, 10, { font: MONO, style: "Medium", size: 11.5, color: t.secondary });

  rect(p, "Divider", 16, 662, 228, 1, { fill: t.rule });
  const enter = frame(p, "Enter", 16, 680, 45, 21, { fill: t.inset, cornerRadius: 5, stroke: t.rule, strokeWeight: 1 });
  text(enter, "Enter", 6, 3, { font: MONO, style: "Medium", size: 10.5, color: t.text });
  text(p, "Apply", 68, 683, { size: 11, color: t.secondary });
  const esc = frame(p, "Esc", 145, 680, 32, 21, { fill: t.inset, cornerRadius: 5, stroke: t.rule, strokeWeight: 1 });
  text(esc, "Esc", 6, 3, { font: MONO, style: "Medium", size: 10.5, color: t.text });
  text(p, "Revert", 184, 683, { size: 11, color: t.secondary });
};

const visibilityContent = (p, t) => {
  text(p, "6 of 8 layers visible", 16, 96, { font: MONO, style: "Medium", size: 10.5, color: t.muted });
  icon(p, "Restore all layers", "rotate-clockwise", 230, 96, t.muted, 1.4, 14);
  visibility(p, 126, t);
};

const tabPanel = (parent, name, x, y, t, state) => {
  const p = frame(parent, name, x, y, 260, 718, { fill: t.panel, cornerRadius: 10 });
  panelHeader(p, t);
  const labels = ["Inspector", "Project", "Visibility"];
  const active = state === "inspector" ? 0 : state === "project" ? 1 : 2;
  tabs(p, 56, labels, active, t);
  if (state === "inspector") inspectorContent(p, t);
  else if (state === "project") projectContent(p, t);
  else visibilityContent(p, t);
  return p;
};

// ---------- one Toolbox panel ----------
const panel = (parent, name, x, y, t, variant) => {
  const p = frame(parent, name, x, y, 260, 718, { fill: t.panel, cornerRadius: 10 });
  panelHeader(p, t);

  if (variant === "A") {
    tabs(p, 56, ["Inspector", "Project", "Visibility"], 1, t);
    projectContent(p, t);
  } else if (variant === "B") {
    tabs(p, 56, ["Inspector", "Design"], 1, t);

    text(p, "Project", 16, 96, { font: HEAD, style: "SemiBold", size: 14, color: t.text });
    tree(p, 16, 122, t);

    rect(p, "Divider", 16, 346, 228, 1, { fill: t.rule });
    text(p, "Visibility", 16, 356, { font: HEAD, style: "SemiBold", size: 14, color: t.text });
    icon(p, "Restore layers", "rotate-clockwise", 230, 359, t.muted, 1.4, 14);
    visibility(p, 386, t);
  } else {
    disclosureTitle(p, "Project", 56, t, true);
    tree(p, 16, 82, t);

    rect(p, "Divider", 16, 306, 228, 1, { fill: t.rule });
    disclosureTitle(p, "Visibility", 318, t, true);
    icon(p, "Restore layers", "rotate-clockwise", 230, 321, t.muted, 1.4, 14);
    visibility(p, 344, t);

    rect(p, "Divider", 16, 652, 228, 1, { fill: t.rule });
    disclosureTitle(p, "Inspector", 664, t, false, "R1 · Resistor");
  }

  return p;
};

// ---------- board ----------
push("page.rename", { id: 1, name: "Toolbox variations" });
push("page.setBackground", { id: 1, color: BOARD_BG });

const board = frame(null, "Design Toolbox · variations", 0, 0, 1600, 2080, { fill: BOARD_BG, clip: true });

text(board, "OMNIA · TOOLBOX", 48, 40, { font: MONO, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
text(board, "Design Toolbox", 48, 58, { style: "SemiBold", size: 44, color: WHITE, tracking: -1.2 });
text(
  board,
  "Three ways to add the project tree and layer visibility to Omnia's Toolbox dock, beside the part inspector. Adapted from Multisim's Design Toolbox and drawn with the Theme token values.",
  48,
  122,
  { size: 14.5, color: SECONDARY, w: 1080, lh: "150%" },
);
rtext(board, "Design drafts · 1.0", 1552, 66, { size: 13, style: "Medium", color: SECONDARY });
rtext(board, "260 × 718 frames · Graphite and Gray", 1552, 92, { size: 12, color: MUTED });
rtext(board, "2026-12-17", 1552, 124, { font: MONO, size: 10.5, color: MUTED });
rect(board, "Header rule", 48, 180, 1504, 1, { fill: RULE });

const card = (x, y, t, v) => {
  const c = frame(board, `Card ${v.key} · ${t.name}`, x, y, 488, 884, { fill: CARD_BG, cornerRadius: 20, stroke: RULE, strokeWeight: 1 });
  text(c, `${v.key} · ${v.name}`, 24, 22, { size: 16, style: "SemiBold", color: WHITE });
  text(c, v.sub, 24, 44, { size: 11.5, color: SECONDARY });
  panel(c, `${v.key} · ${v.name} · ${t.name}`, 114, 80, t, v.key);
  text(c, v.note, 24, 814, { size: 12, color: SECONDARY, w: 440, lh: "150%" });
  return c;
};

text(board, "GRAPHITE", 48, 196, { font: MONO, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
VARIANTS.forEach((v, i) => card(48 + i * 508, 220, THEMES.Graphite, v));

text(board, "GRAY", 48, 1124, { font: MONO, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
VARIANTS.forEach((v, i) => card(48 + i * 508, 1148, THEMES.Gray, v));

text(board, "Design Toolbox · variations · 1.0", 48, 2048, { font: MONO, size: 10.5, color: MUTED });
rtext(board, "Omnia design · built in FigCraft", 1552, 2048, { font: MONO, size: 10.5, color: MUTED });

// ---------- page 2: every tab of A ----------
const tabsPage = push("page.add", { name: "A · every tab" }, "tabsPage");
push("page.select", { id: ref(tabsPage) });
push("page.setBackground", { id: ref(tabsPage), color: BOARD_BG });

const tabsBoard = frame(null, "A · Three tabs · every tab", 0, 0, 1600, 2080, { fill: BOARD_BG, clip: true });

text(tabsBoard, "OMNIA · TOOLBOX", 48, 40, { font: MONO, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
text(tabsBoard, "A · Three tabs", 48, 58, { style: "SemiBold", size: 44, color: WHITE, tracking: -1.2 });
text(
  tabsBoard,
  "Every tab: Inspector, Project and Visibility. The Toolbox header and the tab bar stay put; only the content below the tabs changes.",
  48,
  122,
  { size: 14.5, color: SECONDARY, w: 1080, lh: "150%" },
);
rtext(tabsBoard, "Every tab · 1.0", 1552, 66, { size: 13, style: "Medium", color: SECONDARY });
rtext(tabsBoard, "260 × 718 frames · Graphite and Gray", 1552, 92, { size: 12, color: MUTED });
rtext(tabsBoard, "2026-12-17", 1552, 124, { font: MONO, size: 10.5, color: MUTED });
rect(tabsBoard, "Header rule", 48, 180, 1504, 1, { fill: RULE });

const TAB_STATES = [
  {
    key: "1",
    title: "Inspector",
    sub: "R1 · Resistor",
    state: "inspector",
    note: "The current part inspector: symbol, binding, designator and parameters. The active tab names the view.",
  },
  {
    key: "2",
    title: "Project",
    sub: "Oscillator studies",
    state: "project",
    note: "The project tree and the selected sheet summary. The active design carries a mint dot.",
  },
  {
    key: "3",
    title: "Visibility",
    sub: "6 of 8 layers visible",
    state: "visibility",
    note: "Layer visibility in three groups. Checked layers are drawn; off layers are hidden without leaving the document.",
  },
];

const tabCard = (x, y, t, s) => {
  const c = frame(tabsBoard, `Card ${s.title} · ${t.name}`, x, y, 488, 884, { fill: CARD_BG, cornerRadius: 20, stroke: RULE, strokeWeight: 1 });
  text(c, `${s.key} · ${s.title}`, 24, 22, { size: 16, style: "SemiBold", color: WHITE });
  text(c, s.sub, 24, 44, { size: 11.5, color: SECONDARY });
  tabPanel(c, `A · ${s.title} tab · ${t.name}`, 114, 80, t, s.state);
  text(c, s.note, 24, 814, { size: 12, color: SECONDARY, w: 440, lh: "150%" });
  return c;
};

text(tabsBoard, "GRAPHITE", 48, 196, { font: MONO, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
TAB_STATES.forEach((s, i) => tabCard(48 + i * 508, 220, THEMES.Graphite, s));

text(tabsBoard, "GRAY", 48, 1124, { font: MONO, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
TAB_STATES.forEach((s, i) => tabCard(48 + i * 508, 1148, THEMES.Gray, s));

text(tabsBoard, "A · Three tabs · every tab · 1.0", 48, 2048, { font: MONO, size: 10.5, color: MUTED });
rtext(tabsBoard, "Omnia design · built in FigCraft", 1552, 2048, { font: MONO, size: 10.5, color: MUTED });

writeFileSync(new URL("./toolbox-variations.json", import.meta.url), JSON.stringify(cmds));
console.log("ok", cmds.length, "commands");
