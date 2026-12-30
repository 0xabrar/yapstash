// Draws the pictures in docs/images. Each one gets a light and a dark version.
//
//   npm install roughjs opentype.js wawoff2
//   node draw.mjs FONT_DIR OUT_DIR
//
// FONT_DIR has shantell-sans-latin-500-normal.woff2 from the npm package @fontsource/shantell-sans.
import fs from "node:fs";
import path from "node:path";
import rough from "roughjs";
import opentype from "opentype.js";
import wawoff2 from "wawoff2";

const [fontDir, outDir] = process.argv.slice(2);
const fonts = [];
for (const file of fs.readdirSync(fontDir).filter((f) => f.endsWith(".woff2"))) {
  const ttf = Buffer.from(await wawoff2.decompress(fs.readFileSync(path.join(fontDir, file))));
  fonts.push(opentype.parse(ttf.buffer.slice(ttf.byteOffset, ttf.byteOffset + ttf.length)));
}

const THEMES = {
  light: {
    ink: "#1e1e1e", soft: "#6b7280",
    blue: ["#1971c2", "#a5d8ff"], green: ["#2f9e44", "#b2f2bb"], red: ["#e03131", "#ffc9c9"],
    yellow: ["#e67700", "#ffe08a"], violet: ["#6741d9", "#d0bfff"], gray: ["#6b7280", "#dee2e6"],
  },
  dark: {
    ink: "#e9ecef", soft: "#9aa4b2",
    blue: ["#74c0fc", "#1f4b70"], green: ["#69db7c", "#23572f"], red: ["#ff8787", "#6b2a2e"],
    yellow: ["#ffd43b", "#63501a"], violet: ["#b197fc", "#43367a"], gray: ["#9aa4b2", "#39414d"],
  },
};

const gen = rough.generator();
const num = (n) => Math.round(n * 10) / 10;

class Picture {
  constructor(width, height, theme) {
    Object.assign(this, { width, height, theme, parts: [], seed: 7 });
  }
  shape(drawable) {
    for (const p of gen.toPaths(drawable)) {
      const d = p.d.replace(/-?\d+\.\d+/g, (n) => num(+n));
      const dash = drawable.options.strokeLineDash && p.fill === "none" && p.stroke === drawable.options.stroke
        ? ` stroke-dasharray="${drawable.options.strokeLineDash.join(" ")}"` : "";
      this.parts.push(`<path d="${d}" fill="${p.fill || "none"}" stroke="${p.stroke}" stroke-width="${num(p.strokeWidth)}"${dash} stroke-linecap="round" stroke-linejoin="round"/>`);
    }
  }
  options(color, more = {}) {
    const [stroke, fill] = color === "ink" ? [this.theme.ink] : this.theme[color];
    return { seed: this.seed++, roughness: 1.3, bowing: 1.2, stroke, strokeWidth: 2.2, fill,
      fillStyle: "hachure", fillWeight: 1.6, hachureGap: 6, hachureAngle: -41, ...more };
  }
  glyphs(text, size) {
    let x = 0;
    const out = [];
    for (const ch of text) {
      const font = fonts.find((f) => f.charToGlyphIndex(ch) > 0);
      if (!font) throw new Error(`no glyph for ${JSON.stringify(ch)}`);
      const glyph = font.charToGlyph(ch);
      out.push([glyph, font, x]);
      x += (glyph.advanceWidth / font.unitsPerEm) * size;
    }
    return { out, width: x };
  }
  /** `align` is where x is: start, middle or end. y is the middle of the first line. */
  text(x, y, text, { size = 24, color = "ink", align = "middle", gap = 1.25 } = {}) {
    const fill = Array.isArray(this.theme[color]) ? this.theme[color][0] : this.theme[color];
    text.split("\n").forEach((line, i) => {
      const { out, width } = this.glyphs(line, size);
      const left = x - { start: 0, middle: width / 2, end: width }[align];
      const base = y + i * size * gap + size * 0.34;
      const d = out.map(([g, , gx]) => g.getPath(left + gx, base, size).toPathData(1)).join("");
      this.parts.push(`<path d="${d}" fill="${fill}"/>`);
    });
  }
  box(x, y, w, h, text, color, { size = 24, dash, plain, r = 14, small } = {}) {
    const d = `M${x + r} ${y} L${x + w - r} ${y} Q${x + w} ${y} ${x + w} ${y + r} L${x + w} ${y + h - r} Q${x + w} ${y + h} ${x + w - r} ${y + h} L${x + r} ${y + h} Q${x} ${y + h} ${x} ${y + h - r} L${x} ${y + r} Q${x} ${y} ${x + r} ${y}`;
    const more = dash ? { strokeLineDash: [9, 8], fill: undefined } : plain ? { fill: undefined } : { fillStyle: "solid" };
    this.shape(gen.path(d, this.options(color, { roughness: 1, ...more })));
    const lines = text.split("\n");
    const total = (lines.length - 1) * size * 1.25 + (small ? size * 1.15 : 0);
    this.text(x + w / 2, y + h / 2 - total / 2, text, { size });
    if (small) this.text(x + w / 2, y + h / 2 + total / 2 + 2, small, { size: size * 0.75 });
  }
  can(x, y, w, h, text, color, { size = 26, small } = {}) {
    const e = 17;
    const o = this.options(color, { roughness: 0.9, fillStyle: "solid" });
    this.shape(gen.path(`M${x} ${y + e} C${x} ${y - e * 0.35} ${x + w} ${y - e * 0.35} ${x + w} ${y + e} L${x + w} ${y + h - e} C${x + w} ${y + h + e * 0.35} ${x} ${y + h + e * 0.35} ${x} ${y + h - e} Z`, o));
    this.shape(gen.path(`M${x} ${y + e} C${x} ${y + e * 2.3} ${x + w} ${y + e * 2.3} ${x + w} ${y + e}`, this.options(color, { roughness: 0.9, fill: undefined })));
    this.text(x + w / 2, y + h / 2 + (small ? -3 : 10), text, { size });
    if (small) this.text(x + w / 2, y + h / 2 + size * 1.05, small, { size: size * 0.72 });
  }
  /** A curve through the points, with a head at the end. */
  arrow(points, color = "ink", { dash } = {}) {
    const o = this.options(color, { roughness: 0.8, fill: undefined, strokeLineDash: dash ? [8, 8] : undefined });
    this.shape(points.length > 2 ? gen.curve(points, o) : gen.line(...points[0], ...points[1], o));
    const [a, b] = points.slice(-2);
    const angle = Math.atan2(b[1] - a[1], b[0] - a[0]);
    for (const side of [2.65, -2.65]) {
      this.shape(gen.line(...b, b[0] + 17 * Math.cos(angle + side), b[1] + 17 * Math.sin(angle + side), this.options(color, { roughness: 0.6, fill: undefined })));
    }
  }
  save(name) {
    const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${this.width} ${this.height}">${this.parts.join("")}</svg>\n`;
    fs.writeFileSync(path.join(outDir, name), svg);
  }
}

const pictures = {
  // Average shares of the bytes in three sets of Claude Code logs:
  // im-khang.com/blog/claude-code-agent-history-what-fills-it, Apache SkyWalking's
  // ai-sessionizer docs (v0.4.0, Claude Code adapter), and 10 GB of our own.
  "whats-in-a-log": [1000, 300, (p) => {
    p.text(30, 34, "What's inside a Claude/Codex log", { size: 27, align: "start" });
    const left = 30, width = 940, y = 72, h = 104;
    let x = left;
    const parts = [
      [59.2, "red", "59%", "tool output and screenshots"],
      [28.7, "yellow", "29%", "bookkeeping"],
      [9.3, "violet", "9%", "thinking and\ntool calls"],
      [2.8, "green", "3%", ""],
    ];
    for (const [share, color, percent, label] of parts) {
      const w = (width * share) / 100;
      const chat = color === "green";
      p.shape(gen.rectangle(x, y, w - (chat ? 0 : 5), h, p.options(color, chat ? { fillStyle: "solid", roughness: 0.8 } : { roughness: 1.2 })));
      if (!chat) {
        p.text(x + w / 2 - 2, y + h + 30, percent, { size: 28, color });
        p.text(x + w / 2 - 2, y + h + 60, label, { size: 20, color: "soft", gap: 1.15 });
      }
      x += w;
    }
    p.text(862, 32, "3% is what was said", { size: 24, color: "green", align: "end" });
    p.arrow([[872, 32], [926, 36], [954, 62]], "green");
  }],
  // 20.8 GB of our Claude Code logs became 83 MB, which is 99.6% smaller.
  "a-month-of-logs": [1000, 270, (p) => {
    const left = 30;
    p.text(left, 32, "A heavy month of agent logs", { size: 25, align: "start" });
    p.shape(gen.rectangle(left, 60, 800, 60, p.options("red", { roughness: 1.1 })));
    p.text(850, 90, "100 GB", { size: 34, align: "start" });
    p.text(left, 176, "The same chats in yapstash", { size: 25, align: "start" });
    p.shape(gen.rectangle(left, 202, 4, 44, p.options("green", { fillStyle: "solid", roughness: 0.4 })));
    p.text(52, 224, "about 400 MB", { size: 34, color: "green", align: "start" });
  }],
  "how-it-helps": [1000, 400, (p) => {
    p.box(30, 66, 230, 84, "T3 Code threads", "blue", { size: 23 });
    p.arrow([[276, 108], [412, 108]]);
    p.text(343, 81, "every day", { size: 21, color: "soft" });
    p.can(428, 34, 196, 148, "yapstash", "green", { size: 32, small: "just the words" });
    p.arrow([[640, 108], [744, 108]]);
    p.box(760, 44, 212, 134, "How did we\nfix Docker on\nmy laptop?", "blue", { size: 23, plain: true });
    p.text(866, 18, "you ask any agent", { size: 21, color: "soft" });
    p.box(30, 256, 230, 84, "Claude, Codex, and\nOpenCode logs", "yellow", { size: 22 });
    p.arrow([[145, 162], [166, 206], [270, 232], [412, 278]], "red");
    p.arrow([[276, 304], [412, 304]], "red");
    p.box(428, 258, 196, 80, "deleted", "red", { dash: true });
    p.text(526, 366, "30 days after you're done", { size: 21, color: "soft" });
    p.text(645, 298, "gigabytes back", { size: 23, color: "red", align: "start" });
  }],
  "parts": [1000, 268, (p) => {
    p.box(20, 30, 200, 66, "T3 Code threads", "blue", { size: 21 });
    p.box(20, 170, 200, 66, "agent logs", "yellow", { size: 21 });
    p.arrow([[230, 66], [262, 76], [286, 112]]);
    p.arrow([[230, 202], [262, 192], [286, 156]]);
    p.text(296, 50, "messages", { size: 19, color: "soft" });
    p.text(302, 218, "session IDs", { size: 19, color: "soft" });
    p.box(296, 84, 172, 98, "logtrim", "red", { size: 27, small: "saves, deletes" });
    p.arrow([[480, 133], [534, 133]]);
    p.can(546, 74, 140, 116, "chats.db", "green", { size: 24 });
    p.arrow([[698, 133], [752, 133]]);
    p.box(762, 84, 222, 98, "yapstash", "violet", { size: 27, small: "searches and reads" });
  }],
  "before-deleting": [1000, 250, (p) => {
    const steps = [
      ["finished?", "at least 30 days ago"],
      ["idle?", "nothing running"],
      ["copy matches?", "rereads T3 Code"],
    ];
    steps.forEach(([question, small], i) => {
      const x = 20 + i * 252;
      p.box(x, 24, 204, 92, question, "violet", { size: 24, small });
      p.arrow([[x + 212, 72], [x + 244, 72]]);
      p.text(x + 228, 46, "yes", { size: 19, color: "soft" });
      p.arrow([[x + 102, 128], [x + 102, 172]], "gray");
      p.text(x + 116, 149, "no", { size: 19, color: "soft", align: "start" });
    });
    p.box(776, 24, 204, 92, "delete", "red", { size: 24, dash: true, small: "only the originals" });
    p.box(20, 184, 708, 54, "keep it, and check again on the next run", "gray", { size: 22 });
  }],
  "life-of-a-thread": [1000, 180, (p) => {
    p.box(20, 42, 220, 96, "in use", "blue", { size: 27, small: "saved every day" });
    p.arrow([[254, 90], [386, 90]]);
    p.text(320, 64, "you settle it", { size: 20, color: "soft" });
    p.box(400, 42, 220, 96, "settled", "yellow", { size: 27, small: "still on your disk" });
    p.arrow([[634, 90], [766, 90]]);
    p.text(700, 64, "30 days later", { size: 20, color: "soft" });
    p.box(780, 42, 200, 96, "deleted", "red", { size: 27, dash: true, small: "still searchable" });
  }],
};

for (const [name, [width, height, draw]] of Object.entries(pictures)) {
  for (const [theme, colors] of Object.entries(THEMES)) {
    const p = new Picture(width, height, colors);
    draw(p);
    p.save(`${name}-${theme}.svg`);
  }
}
