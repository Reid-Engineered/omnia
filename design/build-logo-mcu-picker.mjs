// MCU Picker feature logo: writes the native FigCraft command script for
// design/mcu-picker-logo.figcraft. Run from design/:
//   node build-logo-mcu-picker.mjs
//   figcraft-cli run --out mcu-picker-logo.figcraft logo-mcu-picker.json
import { writeFileSync } from "node:fs";
import { transformD } from "./symbols.mjs";

const SANS = "Inter";
const MONO = "Source Code Pro";
const DARK = "#0B0B0C";
const PANEL = "#161617";
const INSET = "#0F0F10";
const RAISED = "#1F1F21";
const PAPER = "#EFEDE6";
const INK = "#111112";
const WHITE = "#F2F2F2";
const SECONDARY = "#A1A1A6";
const MUTED = "#6E6E73";
const MINT = "#5FD4A4";
const RULE = "#FFFFFF14";
const RULE_STRONG = "#FFFFFF1F";

// ---------- mark geometry (150 x 150 box) ----------
const BODY = "M49 29 H62 L75 46 L88 29 H101 Q115 29 115 43 V107 Q115 121 101 121 H49 Q35 121 35 107 V43 Q35 29 49 29 Z";
const PINS = "M16 53 H35 M115 53 H134 M16 75 H35 M115 75 H134 M16 97 H35 M115 97 H134";
const MARK_D = `${BODY} ${PINS}`;
const MARK_BOX = 150;
const MARK_STROKE = 10;

const ring = (cx, cy, r) => `M${cx - r} ${cy}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0`;
const chipWithArc = `M49 29 H64 A11 11 0 0 1 86 29 H101 Q114 29 114 42 V109 Q114 122 101 122 H49 Q36 122 36 109 V42 Q36 29 49 29 Z`;
const chipPins = [53, 75, 97].map(y => `M17 ${y} H36 M114 ${y} H133`).join(" ");
const arrow = "M66 50 L66 106 L79 92 L90 112 L102 106 L91 86 L109 84 Z";
const liss = (cx, cy, R) => { let d = ""; for (let i = 0; i <= 720; i++) { const t = (i / 720) * 2 * Math.PI; let x = Math.sin(3 * t + Math.PI / 2), y = Math.sin(4 * t); const X = x * Math.sqrt(1 - y * y / 2), Y = y * Math.sqrt(1 - x * x / 2); d += `${i ? "L" : "M"}${(cx + R * X).toFixed(2)} ${(cy + R * Y).toFixed(2)}`; } return d; };

const ALTERNATES = [
  { name: "Chevron DIP", why: "Selected. The package and the pick share one outline: an inward chevron replaces the round notch, like a dropdown caret folded into the chip.", parts: [{ d: MARK_D, w: MARK_STROKE }] },
  { name: "DIP check", why: "The same package with a check inside. Clear, but the check crowds the body at 22 px and reads more like approval than choice.", parts: [{ d: chipWithArc + " " + chipPins, w: 8 }, { d: "M57 79 L70 92 L95 61", w: 10 }] },
  { name: "Pointer chip", why: "A pointer planted in the package. Literal and friendly, but the arrow becomes the brand and the chip becomes its container.", parts: [{ d: chipWithArc + " " + chipPins, w: 7 }, { d: arrow, fill: true }] },
  { name: "Node chip", why: "Omnia's node ring runs through the centre pin. Calm and clearly in the family, yet it says circuit node more than choose a device.", parts: [{ d: chipWithArc + " " + chipPins, w: 8 }, { d: ring(75, 75, 20) + " M17 75 H55 M95 75 H133", w: 8 }] },
  { name: "Wave chip", why: "A clock pulse runs through the centre pin. It says digital and MCU, but the waveform fills the small sizes and hides the picker idea.", parts: [{ d: MARK_D + " M17 75 H42 V56 H62 V94 H88 V75 H133", w: 8 }] },
  { name: "Solid badge", why: "A filled tile with pin nubs and a cut check. Strong as an app icon, but a second visual language beside Omnia's line marks.", parts: [
    { d: "M47 31 H103 Q114 31 114 42 V108 Q114 119 103 119 H47 Q36 119 36 108 V42 Q36 31 47 31 Z", fill: true },
    { d: [50, 75, 100].map(y => `M17 ${y} H37 M113 ${y} H133`).join(" "), w: 10 },
    { d: "M57 77 L70 90 L94 61", w: 12, cut: true },
  ]},
];

const PLACE_MCU = "M4 4 H16 V16 H4 Z M7.5 7.5 H12.5 V12.5 H7.5 Z M2 8 H4 M2 12 H4 M16 8 H18 M16 12 H18 M8 2 V4 M12 2 V4 M8 16 V18 M12 16 V18";

// Chevron DIP variations: one axis changes per variant, the package and inward chevron stay.
const chevronDIP = ({ body = {}, notch = {}, pins = [53, 75, 97], stroke = 10, solid = false } = {}) => {
  const { x = 35, y = 29, w = 80, h = 92, r = 14 } = body;
  const { x: nx = 62, d = 17 } = notch;
  const outline = `M${x + r} ${y} H${nx} L75 ${y + d} L${150 - nx} ${y} H${x + w - r} Q${x + w} ${y} ${x + w} ${y + r} V${y + h - r} Q${x + w} ${y + h} ${x + w - r} ${y + h} H${x + r} Q${x} ${y + h} ${x} ${y + h - r} V${y + r} Q${x} ${y} ${x + r} ${y} Z`;
  const pinPath = pins.map(yy => `M16 ${yy} H${x} M${x + w} ${yy} H134`).join(" ");
  return solid
    ? [{ d: outline, fill: true }, { d: pinPath, w: stroke }]
    : [{ d: `${outline} ${pinPath}`, w: stroke }];
};

const VARIANTS = [
  {
    name: "Original",
    why: "Your pick: 80 × 92 body, 17-deep chevron, stroke 10, three pins a side.",
    parts: [{ d: MARK_D, w: MARK_STROKE }],
  },
  {
    name: "Deep notch",
    why: "Deeper 22-unit chevron: a stronger M that keeps the pick clear at 22 px.",
    parts: chevronDIP({ notch: { x: 61, d: 22 } }),
  },
  {
    name: "Wide notch",
    why: "Wider 15-deep chevron opens the top edge and keeps the package calm.",
    parts: chevronDIP({ notch: { x: 56, d: 15 } }),
  },
  {
    name: "Four pins",
    why: "Four pins a side at stroke 9 nods to the 28-pin DIP and keeps the interior open.",
    parts: chevronDIP({ pins: [46, 65, 84, 103], stroke: 9 }),
  },
  {
    name: "Two pins",
    why: "Two pins a side at stroke 11 is the boldest and quietest option.",
    parts: chevronDIP({ pins: [60, 90], stroke: 11 }),
  },
  {
    name: "Solid package",
    why: "Filled body with a chevron cutout; works as an app icon or selected state.",
    parts: chevronDIP({ solid: true }),
  },
];

// ---------- command builder ----------
const cmds = [];
let n = 0;
const id = () => "M" + n++;
const ref = (a) => ({ $ref: a });
const push = (command, params, as) => { const c = { command, params }; if (as) c.as = as; cmds.push(c); return as; };
const frame = (parent, name, x, y, w, h, props = {}) =>
  push("frame.create", { parent: parent ? ref(parent) : undefined, name, x, y, width: w, height: h, select: false, props: { fill: "none", clip: true, ...props } }, id());
const rect = (parent, name, x, y, w, h, props = {}) =>
  push("node.create", { type: "rectangle", parent: ref(parent), name, x, y, width: w, height: h, select: false, props }, id());
const text = (parent, s, x, y, o = {}) => {
  const props = {
    fontFamily: o.font || (o.mono ? MONO : SANS),
    fontStyle: o.style || "Regular",
    fontSize: o.size || 13,
    fill: o.color || WHITE,
  };
  if (o.lh) props.lineHeight = o.lh;
  if (o.tracking !== undefined) props.letterSpacing = o.tracking;
  if (o.align) props.textAlign = o.align;
  const p = { parent: parent ? ref(parent) : undefined, text: s, x, y, select: false, props };
  if (o.w) p.width = o.w;
  if (o.name) p.name = o.name;
  return push("text.create", p, id());
};
const rtext = (parent, s, right, y, o = {}) => {
  const w = o.w || 300;
  return text(parent, s, right - w, y, { ...o, w, align: "right" });
};
const vector = (parent, name, path, x, y, props = {}) =>
  push("vector.create", { parent: ref(parent), name, path, x, y, select: false, props: { fill: "none", ...props } }, id());
const instance = (component, parent, x, y, as) =>
  push("instance.create", { component: ref(component), parent: ref(parent), x, y }, as || id());
const scale = (target, factor) => push("transform.scale", { ids: [ref(target)], factor });
const setMode = (target, collection, mode) => push("variable.setMode", { ids: [typeof target === "number" ? target : ref(target)], collection, mode });
const drawMark = (parent, mk, x, y, size, fg, bg) => {
  const k = size / 150;
  for (const p of mk.parts) {
    const d = transformD(p.d, { x, y, size });
    const props = p.fill
      ? { fill: fg }
      : { fill: "none", stroke: p.cut ? bg : fg, strokeWeight: +(p.w * k).toFixed(2), strokeCap: "round", strokeJoin: "round" };
    vector(parent, mk.name, d, 0, 0, props);
  }
};
const markInstance = (component, parent, x, y, boxSize) => {
  const i = instance(component, parent, x, y);
  if (boxSize !== 150) scale(i, boxSize / 150);
  return i;
};
const tileInstance = (component, parent, centerX, centerY, size) => {
  const i = instance(component, parent, +(centerX - size / 2).toFixed(2), +(centerY - size / 2).toFixed(2));
  if (size !== 120) scale(i, size / 120);
  return i;
};

// ---------- variables ----------
push("variable.createCollection", { name: "Surface", modes: ["Dark", "Light"] });
push("variable.create", { collection: "Surface", name: "logo/ink", type: "color", values: { Dark: WHITE, Light: INK } });
push("variable.create", { collection: "Surface", name: "logo/secondary", type: "color", values: { Dark: SECONDARY, Light: "#55555A" } });

// ---------- page 1: Components ----------
push("page.rename", { id: 1, name: "Components" });
push("page.setBackground", { id: 1, color: DARK });
setMode(1, "Surface", "Dark");
text(null, "MCU Picker · components", 48, 40, { size: 28, style: "SemiBold", tracking: -0.6 });
text(null, "Editable masters used by the logo board. Mark colour switches with the Surface variable (Dark / Light).", 48, 78, { size: 13.5, color: SECONDARY, w: 760 });

// Mark
const markFrame = frame(null, "MCU Picker / Mark", 48, 132, 150, 150, { fill: "none", clip: false });
vector(markFrame, "DIP package with chevron notch", MARK_D, 0, 0, { stroke: { $var: "logo/ink" }, strokeWeight: MARK_STROKE, strokeCap: "round", strokeJoin: "round" });
const markComp = markFrame;
push("component.create", { ids: [ref(markFrame)] });
text(null, "MCU Picker / Mark", 48, 296, { mono: true, size: 11, color: SECONDARY });
text(null, "150 box · stroke 10 · 3 pins a side", 48, 316, { mono: true, size: 10, color: MUTED });

// Lockup
const lockFrame = frame(null, "MCU Picker / Lockup", 48, 384, 320, 120, { fill: "none", clip: false });
const lockMark = instance(markFrame, lockFrame, 0, 8);
scale(lockMark, 112 / 150);
text(lockFrame, "MCU Picker", 130, 44, { font: SANS, style: "SemiBold", size: 32, tracking: -0.6, color: { $var: "logo/ink" }, name: "Wordmark" });
text(lockFrame, "Microcontroller picker", 132, 93, { mono: true, size: 11.5, tracking: 0.1, color: { $var: "logo/secondary" }, name: "Subline" });
const lockComp = lockFrame;
push("component.create", { ids: [ref(lockFrame)] });
text(null, "MCU Picker / Lockup", 48, 520, { mono: true, size: 11, color: SECONDARY });
text(null, "Mark + Inter SemiBold wordmark + Source Code Pro subline", 48, 540, { mono: true, size: 10, color: MUTED });

// App tile
const tileFrame = frame(null, "MCU Picker / App tile", 440, 132, 120, 120, { fill: WHITE, cornerRadius: 26 });
const tileMark = transformD(MARK_D, { x: 10, y: 10, size: 100 });
vector(tileFrame, "DIP package with chevron notch", tileMark, 0, 0, { stroke: INK, strokeWeight: +(MARK_STROKE * 100 / 150).toFixed(2), strokeCap: "round", strokeJoin: "round" });
const tileComp = tileFrame;
push("component.create", { ids: [ref(tileFrame)] });
text(null, "MCU Picker / App tile", 440, 268, { mono: true, size: 11, color: SECONDARY });
text(null, "120 tile · 28 radius · ink on paper", 440, 288, { mono: true, size: 10, color: MUTED });

// ---------- page 2: Main logo board ----------
const pMain = push("page.add", { name: "MCU Picker logo" }, "pMain");
push("page.select", { id: ref(pMain) });
push("page.setBackground", { id: ref(pMain), color: DARK });
setMode(pMain, "Surface", "Dark");
const board = frame(null, "MCU Picker · logo", 0, 0, 1600, 1080, { fill: DARK, clip: true });

// Header
text(board, "OMNIA  ·  FEATURE MARK", 48, 44, { mono: true, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
text(board, "MCU Picker", 48, 62, { size: 46, style: "SemiBold", color: WHITE, tracking: -1.2 });
text(board, "A DIP package with its orientation notch drawn as a downward chevron. The chip says microcontroller; the notch is the pick.", 48, 126, { size: 14.5, color: SECONDARY, w: 1040, lh: "150%" });
rtext(board, "Feature identity · 1.0", 1552, 66, { size: 13, style: "Medium", color: SECONDARY, w: 400 });
rtext(board, "Graphite, paper and one mint accent.", 1552, 90, { size: 12, color: MUTED, w: 400 });
rtext(board, "Primary mark · 2026", 1552, 126, { mono: true, size: 10.5, color: MUTED, w: 400 });

// Hero left card
const hero = frame(board, "Primary lockup", 48, 188, 1016, 388, { fill: PANEL, cornerRadius: 20 });
text(hero, "PRIMARY LOCKUP", 28, 22, { mono: true, style: "Medium", size: 10.5, color: MUTED, tracking: 1.2 });
rtext(hero, "Horizontal · mark + wordmark", 988, 22, { size: 11, color: MUTED, w: 300 });
const heroDark = frame(hero, "Graphite ground", 28, 52, 600, 312, { fill: DARK, cornerRadius: 14 });
{
  let d = "";
  for (let gx = 16; gx < 600; gx += 24) for (let gy = 16; gy < 312; gy += 24) d += `M${gx} ${gy}h1.1v1.1h-1.1z`;
  vector(heroDark, "Dot grid", d, 0, 0, { fill: "#FFFFFF0A" });
}
const heroLock = instance(lockComp, heroDark, 60, 60);
scale(heroLock, 1.5);
text(heroDark, "1.5× lockup on graphite", 20, 284, { mono: true, size: 9.5, color: MUTED });

const heroPaper = frame(hero, "Paper ground", 644, 52, 344, 312, { fill: PAPER, cornerRadius: 14 });
setMode(heroPaper, "Surface", "Light");
const paperLock = instance(lockComp, heroPaper, 12, 90);
text(heroPaper, "1.0× lockup on paper", 18, 284, { mono: true, size: 9.5, color: MUTED });

// Hero right card
const scaleCard = frame(board, "Mark and scale", 1080, 188, 472, 388, { fill: PANEL, cornerRadius: 20 });
text(scaleCard, "MARK & SCALE", 24, 22, { mono: true, style: "Medium", size: 10.5, color: MUTED, tracking: 1.2 });
rtext(scaleCard, "One line, invertible", 448, 22, { size: 11, color: MUTED, w: 200 });
const markDark = frame(scaleCard, "Mark on graphite", 24, 52, 424, 160, { fill: DARK, cornerRadius: 14 });
markInstance(markComp, markDark, 137, 5, 150);
const sizesPanel = frame(scaleCard, "Sizes on paper", 24, 224, 424, 104, { fill: PAPER, cornerRadius: 14 });
const sizeCenters = [44, 128, 212, 296, 380];
const sizes = [56, 40, 28, 22, 16];
sizes.forEach((s, i) => {
  tileInstance(tileComp, sizesPanel, sizeCenters[i], 38, s);
  text(sizesPanel, String(s), sizeCenters[i] - 25, 78, { mono: true, size: 10, color: "#55555A", w: 50, align: "center" });
});
text(scaleCard, "16 px minimum · 22 px in the toolbar", 24, 346, { mono: true, size: 10.5, color: MUTED });

// Row 2: Construction
const constructCard = frame(board, "Construction", 48, 596, 488, 300, { fill: PANEL, cornerRadius: 20 });
text(constructCard, "CONSTRUCTION", 24, 22, { mono: true, style: "Medium", size: 10.5, color: MUTED, tracking: 1.2 });
rtext(constructCard, "150 × 150 box", 464, 22, { mono: true, size: 10, color: MUTED, w: 160 });
const drawInset = frame(constructCard, "Construction grid", 24, 52, 440, 164, { fill: INSET, cornerRadius: 12 });
vector(drawInset, "150 box guide", "M145 7 H295 V157 H145 Z", 0, 0, { stroke: "#FFFFFF1F", strokeWeight: 1, dashes: [4, 4] });
vector(drawInset, "Centre guide", "M145 82 H295 M220 7 V157", 0, 0, { stroke: "#FFFFFF12", strokeWeight: 1 });
markInstance(markComp, drawInset, 145, 7, 150);
text(drawInset, "150 × 150", 12, 10, { mono: true, size: 9.5, color: MUTED });
rtext(drawInset, "stroke 10", 428, 142, { mono: true, size: 9.5, color: MUTED, w: 120 });
text(constructCard, "Body 80 × 92, corner radius 14, stroke 10. Three pins a side on a 22 grid. The notch is a 26 × 17 chevron cut into the top edge.", 24, 230, { size: 12.5, color: SECONDARY, w: 440, lh: "150%" });

// Row 2: Palette & type
const typeCard = frame(board, "Palette and type", 556, 596, 488, 300, { fill: PANEL, cornerRadius: 20 });
text(typeCard, "PALETTE & TYPE", 24, 22, { mono: true, style: "Medium", size: 10.5, color: MUTED, tracking: 1.2 });
const swatches = [
  { x: 24, fill: DARK, stroke: RULE_STRONG, name: "Graphite", hex: "0B0B0C" },
  { x: 174, fill: PAPER, stroke: null, name: "Paper", hex: "EFEDE6" },
  { x: 324, fill: MINT, stroke: null, name: "Mint", hex: "5FD4A4" },
];
for (const sw of swatches) {
  frame(typeCard, `Swatch ${sw.name}`, sw.x, 52, 140, 60, { fill: sw.fill, cornerRadius: 10, ...(sw.stroke ? { stroke: sw.stroke, strokeWeight: 1 } : {}) });
  text(typeCard, sw.name, sw.x, 120, { size: 11.5, style: "Medium", color: WHITE });
  text(typeCard, sw.hex, sw.x, 138, { mono: true, size: 9.5, color: MUTED });
}
rect(typeCard, "Rule", 24, 166, 440, 1, { fill: RULE });
text(typeCard, "MCU Picker", 24, 182, { size: 24, style: "SemiBold", tracking: -0.5, color: WHITE });
rtext(typeCard, "Inter SemiBold · 32 / −0.6", 464, 188, { size: 11, color: MUTED, w: 260 });
text(typeCard, "MICROCONTROLLER PICKER", 24, 226, { mono: true, size: 10.5, color: SECONDARY, tracking: 1.2 });
rtext(typeCard, "Source Code Pro Regular · 11.5", 464, 226, { size: 11, color: MUTED, w: 260 });
text(typeCard, "The subline is optional; below 22 px use the mark alone.", 24, 258, { size: 11.5, color: MUTED, w: 440 });

// Row 2: In the picker
const pickerCard = frame(board, "In the picker", 1064, 596, 488, 300, { fill: PANEL, cornerRadius: 20 });
text(pickerCard, "IN THE PICKER", 24, 22, { mono: true, style: "Medium", size: 10.5, color: MUTED, tracking: 1.2 });
const picker = frame(pickerCard, "Picker popover", 24, 52, 440, 134, { fill: INSET, cornerRadius: 12, stroke: RULE_STRONG, strokeWeight: 1 });
markInstance(markComp, picker, 12, 8, 30);
text(picker, "MCU Picker", 50, 9, { size: 13, style: "SemiBold", color: WHITE });
text(picker, "Microcontrollers · 1 part", 50, 27, { size: 10.5, color: SECONDARY });
rect(picker, "Header rule", 0, 46, 440, 1, { fill: RULE });
const partRow = frame(picker, "Part row", 8, 54, 424, 66, { fill: RAISED, cornerRadius: 8 });
// 20-grid chip glyph from the app toolbar, scaled to 22 px.
const partIcon = transformD(PLACE_MCU, { x: 18, y: 22, size: 22 * 150 / 20 });
vector(partRow, "ATmega328P symbol", partIcon, 0, 0, { stroke: SECONDARY, strokeWeight: +(1.318182 * 22 / 20).toFixed(2), strokeCap: "round", strokeJoin: "round" });
text(partRow, "ATmega328P", 52, 15, { size: 13, style: "Medium", color: WHITE });
text(partRow, "28-pin DIP · schematic only", 52, 34, { size: 10.5, color: SECONDARY });
text(pickerCard, "The mark anchors the picker header without competing with part names. Shown with ATmega328P, the first target.", 24, 206, { size: 11.5, color: SECONDARY, w: 440, lh: "145%" });

// Row 3: rules
rect(board, "Rules rule", 48, 920, 1504, 1, { fill: RULE });
const rules = [
  { x: 48, title: "01 · CLEAR SPACE", body: "Keep one pin length clear on every side, including beside type." },
  { x: 556, title: "02 · MINIMUM SIZE", body: "16 px minimum; 22 px in the toolbar; 48 px in the picker header." },
  { x: 1064, title: "03 · PAIRING", body: "For Omnia's MCU feature. Omnia keeps the Lissajous globe-O mark." },
];
for (const r of rules) {
  text(board, r.title, r.x, 940, { mono: true, style: "Medium", size: 10.5, color: MINT, tracking: 1.1 });
  text(board, r.body, r.x, 964, { size: 12.5, color: SECONDARY, w: 440, lh: "150%" });
}
text(board, "MCU Picker · feature identity 1.0", 48, 1042, { mono: true, size: 10.5, color: MUTED });
rtext(board, "Omnia design · built in FigCraft", 1552, 1042, { mono: true, size: 10.5, color: MUTED, w: 400 });

// ---------- page 3: Explorations ----------
const pExp = push("page.add", { name: "Explorations" }, "pExp");
push("page.select", { id: ref(pExp) });
push("page.setBackground", { id: ref(pExp), color: DARK });
const explore = frame(null, "MCU Picker · explorations", 0, 0, 1600, 952, { fill: DARK, clip: true });
text(explore, "OMNIA  ·  FEATURE MARK", 48, 40, { mono: true, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
text(explore, "MCU Picker · explorations", 48, 58, { size: 40, style: "SemiBold", color: WHITE, tracking: -1 });
text(explore, "Six directions from the first pass. The chevron notch won: it is the only one that carries both the package and the choice in one stroke.", 48, 112, { size: 14, color: SECONDARY, w: 1100, lh: "150%" });

const CW = 488, CH = 360;
ALTERNATES.forEach((mk, i) => {
  const col = i % 3, row = Math.floor(i / 3);
  const cx = 48 + col * (CW + 20), cy = 168 + row * (CH + 16);
  const card = frame(explore, `${i + 1} · ${mk.name}`, cx, cy, CW, CH, { fill: PANEL, cornerRadius: 20 });
  const dt = frame(card, "on dark", 16, 16, 220, 152, { fill: DARK, cornerRadius: 12 });
  drawMark(dt, mk, 58, 24, 104, WHITE, DARK);
  const lt = frame(card, "on paper", 252, 16, 220, 152, { fill: PAPER, cornerRadius: 12 });
  drawMark(lt, mk, 58, 24, 104, INK, PAPER);
  // small icon ramp
  const iconSpecs = [[52, 16], [32, 82], [22, 126]];
  for (const [s, x] of iconSpecs) {
    const y = 184 + (52 - s) / 2;
    const tile = frame(card, `icon ${s}`, x, y, s, s, { fill: WHITE, cornerRadius: Math.round(s * 0.22) });
    drawMark(tile, mk, s * 0.12, s * 0.12, s * 0.76, INK, WHITE);
  }
  // mini lockup
  drawMark(card, mk, 172, 192, 40, WHITE, PANEL);
  text(card, "MCU Picker", 220, 203, { size: 18, style: "SemiBold", tracking: -0.3, color: WHITE });
  if (i === 0) {
    const pill = frame(card, "Selected badge", 390, 252, 82, 22, { fill: MINT, cornerRadius: 11 });
    text(pill, "SELECTED", 0, 5, { mono: true, style: "SemiBold", size: 9, color: DARK, w: 82, align: "center", tracking: 0.8 });
  }
  text(card, `${i + 1}`, 16, 254, { mono: true, size: 11, color: MUTED });
  text(card, mk.name, 38, 250, { size: 16, style: "SemiBold", color: WHITE });
  text(card, mk.why, 16, 280, { size: 12, color: SECONDARY, w: 456, lh: "150%" });
});

// ---------- page 4: Variations ----------
const pVar = push("page.add", { name: "Variations" }, "pVar");
push("page.select", { id: ref(pVar) });
push("page.setBackground", { id: ref(pVar), color: DARK });
const variations = frame(null, "MCU Picker · variations", 0, 0, 1600, 1000, { fill: DARK, clip: true });
text(variations, "OMNIA  ·  FEATURE MARK", 48, 40, { mono: true, style: "Medium", size: 11, color: MINT, tracking: 1.3 });
text(variations, "MCU Picker · variations", 48, 58, { size: 40, style: "SemiBold", color: WHITE, tracking: -1 });
text(variations, "Variations on the first mark, each changing one axis: notch depth, notch width, pin count or fill. The package and the inward chevron stay constant.", 48, 112, { size: 14, color: SECONDARY, w: 1180, lh: "150%" });

VARIANTS.forEach((mk, i) => {
  const col = i % 3, row = Math.floor(i / 3);
  const cx = 48 + col * (CW + 20), cy = 168 + row * (CH + 16);
  const card = frame(variations, `${i + 1} · ${mk.name}`, cx, cy, CW, CH, { fill: PANEL, cornerRadius: 20 });
  const dt = frame(card, "on dark", 16, 16, 220, 152, { fill: DARK, cornerRadius: 12 });
  drawMark(dt, mk, 58, 24, 104, WHITE, DARK);
  const lt = frame(card, "on paper", 252, 16, 220, 152, { fill: PAPER, cornerRadius: 12 });
  drawMark(lt, mk, 58, 24, 104, INK, PAPER);
  const iconSpecs = [[52, 16], [32, 82], [22, 126]];
  for (const [s, x] of iconSpecs) {
    const y = 184 + (52 - s) / 2;
    const tile = frame(card, `icon ${s}`, x, y, s, s, { fill: WHITE, cornerRadius: Math.round(s * 0.22) });
    drawMark(tile, mk, s * 0.12, s * 0.12, s * 0.76, INK, WHITE);
  }
  drawMark(card, mk, 172, 192, 40, WHITE, PANEL);
  text(card, "MCU Picker", 220, 203, { size: 18, style: "SemiBold", tracking: -0.3, color: WHITE });
  if (i === 0) {
    const pill = frame(card, "Base badge", 412, 252, 60, 22, { fill: MINT, cornerRadius: 11 });
    text(pill, "BASE", 0, 5, { mono: true, style: "SemiBold", size: 9, color: DARK, w: 60, align: "center", tracking: 0.8 });
  }
  text(card, `${i + 1}`, 16, 254, { mono: true, size: 11, color: MUTED });
  text(card, mk.name, 38, 250, { size: 16, style: "SemiBold", color: WHITE });
  text(card, mk.why, 16, 280, { size: 12, color: SECONDARY, w: 456, lh: "150%" });
});

rect(variations, "Footer rule", 48, 932, 1504, 1, { fill: RULE });
text(variations, "MCU Picker · Chevron DIP variations", 48, 950, { mono: true, size: 10.5, color: MUTED });
rtext(variations, "Open the FigCraft file to compare at actual size", 1552, 950, { mono: true, size: 10.5, color: MUTED, w: 500 });

// order pages: main, variations, explorations, components; open on main
push("page.move", { id: ref(pMain), index: 0 });
push("page.move", { id: ref(pVar), index: 1 });
push("page.move", { id: ref(pExp), index: 2 });
push("page.setOpening", { id: ref(pMain) });
push("object.setThumbnail", { id: ref(board) });

const script = [
  ...cmds,
];
writeFileSync(new URL("./logo-mcu-picker.json", import.meta.url), JSON.stringify(script));
console.log("commands", script.length);
