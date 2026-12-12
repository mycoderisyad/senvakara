// Generate THIRD_PARTY_NOTICES.md for the Windows installer (task QA-04).
//
// Covers everything that ends up in the shipped program:
//  - Rust crates linked into senvakara (the Slint app) and into senvakara-rdp (the RDP helper
//    built from rdp-helper/, its own Cargo workspace) for x86_64-pc-windows-msvc
//    (normal dependencies only; build/dev dependencies are not shipped), and into
//    senvakara-agent (the Linux agent, MON-IMPL-38) for both musl targets it ships for,
//  - musl libc, linked statically into the agent binaries,
//  - the scrcpy-server binary embedded in the executable,
//  - the Slint attribution required by its royalty-free licence.
// The brand glyphs on node cards (ADR-039, WF-PROD-32): hand-written in
// apps/senvakara/resources/BRAND_GLYPHS.md and copied in verbatim; a unit test keeps it in step
// with the glyph files and the BRANDS table. Every other icon in apps/senvakara/ui/icons is the
// project's own drawing; the only bundled font is Inter.
// License texts are copied from each package's own LICENSE/COPYING/NOTICE
// files and de-duplicated; packages without such files are listed.
//
// Usage (repo root):  node tools/licenses/gen-notices.mjs
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const root = path.resolve(path.dirname(new URL(import.meta.url).pathname.replace(/^\/(\w:)/, "$1")), "../..");
const out = path.join(root, "apps/senvakara/resources/THIRD_PARTY_NOTICES.md");
const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense)([-._].*)?$/i;

const run = (cmd, args, cwd = root) => execFileSync(cmd, args, { cwd, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 });
const licenseFiles = (dir) =>
  fs
    .readdirSync(dir)
    .filter((f) => LICENSE_FILE.test(f) && fs.statSync(path.join(dir, f)).isFile())
    .sort();

// ---------- Rust ----------
// Two Cargo workspaces ship: the main one (senvakara.exe, and senvakara-agent for Linux) and
// rdp-helper/ (senvakara-rdp.exe, its own Cargo.lock). Same rules for all; packages are
// de-duplicated by name+version and tagged with the binary they are linked into.
const TARGET = "x86_64-pc-windows-msvc";
const workspaces = [
  { bin: "senvakara", target: TARGET, treeArgs: ["-p", "senvakara"], metaArgs: [] },
  {
    bin: "senvakara-rdp",
    target: TARGET,
    treeArgs: ["--locked", "--manifest-path", "rdp-helper/Cargo.toml"],
    metaArgs: ["--locked", "--manifest-path", "rdp-helper/Cargo.toml"],
  },
  // The agent ships for both targets; a crate used on only one of them is listed too.
  { bin: "senvakara-agent", target: "x86_64-unknown-linux-musl", treeArgs: ["-p", "senvakara-agent"], metaArgs: [] },
  { bin: "senvakara-agent", target: "aarch64-unknown-linux-musl", treeArgs: ["-p", "senvakara-agent"], metaArgs: [] },
];
const byKey = new Map();
for (const ws of workspaces) {
  const tree = run("cargo", [
    "tree", ...ws.treeArgs, "-e", "normal", "--target", ws.target, "--prefix", "none", "-f", "{p}",
  ]);
  const wanted = new Set(
    tree
      .split(/\r?\n/)
      .map((l) => l.trim().match(/^(\S+) v(\S+)/))
      .filter(Boolean)
      .map((m) => `${m[1]}@${m[2]}`),
  );
  const meta = JSON.parse(run("cargo", ["metadata", "--format-version", "1", "--filter-platform", ws.target, ...ws.metaArgs]));
  for (const p of meta.packages) {
    const key = `${p.name}@${p.version}`;
    if (!wanted.has(key) || p.name.startsWith("senvakara-")) continue;
    if (!byKey.has(key)) {
      byKey.set(key, {
        eco: "Rust crate",
        name: p.name,
        version: p.version,
        license: p.license ?? p.license_file ?? "unknown",
        repo: p.repository ?? "",
        authors: p.authors ?? [],
        dir: path.dirname(p.manifest_path),
        bins: new Set(),
      });
    }
    byKey.get(key).bins.add(ws.bin);
  }
}
// Kind column: plain "Rust crate" when it is in the main app, otherwise name the binaries.
const ONLY = { "senvakara-rdp": "senvakara-rdp.exe", "senvakara-agent": "Linux agent" };
const rust = [...byKey.values()].map((p) => ({
  ...p,
  eco: p.bins.has("senvakara")
    ? "Rust crate"
    : `Rust crate (${[...p.bins].map((b) => ONLY[b]).sort().join(", ")} only)`,
}));

// ---------- texts ----------
const all = [...rust].sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
const texts = new Map(); // hash -> { text, users: [] }
const missing = [];
for (const pkg of all) {
  const files = licenseFiles(pkg.dir);
  pkg.texts = [];
  if (files.length === 0) missing.push(pkg);
  for (const f of files) {
    const text = fs.readFileSync(path.join(pkg.dir, f), "utf8").replace(/\r\n/g, "\n").trim();
    const h = createHash("sha256").update(text).digest("hex").slice(0, 12);
    if (!texts.has(h)) texts.set(h, { text, users: [] });
    texts.get(h).users.push(`${pkg.name} ${pkg.version} (${f})`);
    pkg.texts.push(h);
  }
}

// scrcpy-server is Apache-2.0; take the canonical Apache text from a crate that ships it.
const apache = [...texts.entries()].find(([, t]) => /Apache License\s+Version 2\.0, January 2004/.test(t.text) && /END OF TERMS AND CONDITIONS/.test(t.text));
if (!apache) throw new Error("no full Apache-2.0 text found among dependencies");
apache[1].users.push("scrcpy-server 3.3.3 (embedded in the executable)");

const lines = [];
lines.push("# Third-party components in Senvakara", "");
lines.push("Generated by `tools/licenses/gen-notices.mjs`. Senvakara itself is not covered by this file.", "");
lines.push("## User interface toolkit", "");
lines.push("Senvakara's interface is made with [Slint](https://slint.dev), used under the Slint Royalty-free License 2.0. The attribution is also shown in Settings > About.", "");
lines.push("## Bundled binary", "");
lines.push("### scrcpy-server v3.3.3", "");
lines.push("- File: `scrcpy-server-v3.3.3`, embedded in `senvakara.exe` and pushed to an Android device at run time for screen mirroring");
lines.push("- Source: https://github.com/Genymobile/scrcpy (release v3.3.3), unmodified");
lines.push("- SHA-256: `7e70323ba7f259649dd4acce97ac4fefbae8102b2c6d91e2e7be613fd5354be0` (verified before every push)");
lines.push("- Copyright (C) 2018 Genymobile; Copyright (C) 2018-2025 Romain Vimont");
lines.push(`- License: Apache License 2.0 — full text below as [${apache[0]}](#text-${apache[0]})`, "");
lines.push("### Linux agent (senvakara-agent)", "");
lines.push("- Files: `senvakara-agent-x86_64-linux-musl` and `senvakara-agent-aarch64-linux-musl`, shipped next to `senvakara.exe` and installed on a Linux server only when you set up monitoring there");
lines.push("- Built from this repository (`apps/senvakara-agent`); the Rust crates it links are listed below with the kind \"Linux agent\"");
lines.push("- musl libc (https://www.musl-libc.org/) is linked statically into both files. Copyright Rich Felker, et al.; MIT License, as set out in the COPYRIGHT file of the musl source", "");
lines.push("## Bundled font", "");
lines.push("### Inter 4.1 (Regular, Medium, SemiBold)", "");
lines.push("- Files: `apps/senvakara/ui/fonts/Inter-*.ttf`, embedded in `senvakara.exe` as the interface font");
lines.push("- Source: https://github.com/rsms/inter (release v4.1), unmodified");
lines.push("- License: SIL Open Font License 1.1 — full text below", "");
lines.push("```text", fs.readFileSync(path.join(root, "apps/senvakara/ui/fonts/Inter-LICENSE.txt"), "utf8").trim(), "```", "");
lines.push(fs.readFileSync(path.join(root, "apps/senvakara/resources/BRAND_GLYPHS.md"), "utf8").replace(/\r\n/g, "\n").trim(), "");
lines.push("## Mozilla Public License 2.0 components", "");
lines.push("The following MPL-2.0 components are used unmodified. Their source code is available from the listed repositories (and, for Rust crates, from https://crates.io).", "");
for (const p of all.filter((p) => /MPL/.test(p.license))) lines.push(`- ${p.name} ${p.version} — ${p.repo || "see package registry"}`);
lines.push("");
lines.push(`## Components (${all.length})`, "");
lines.push("| Component | Version | Kind | License | License texts |", "|---|---|---|---|---|");
for (const p of all) lines.push(`| ${p.name} | ${p.version} | ${p.eco} | ${p.license.replace(/\|/g, "/")} | ${p.texts.map((h) => `[${h}](#text-${h})`).join(" ") || "—"} |`);
lines.push("");
if (missing.length) {
  lines.push("## Components whose package ships no license file", "");
  lines.push("These are covered by the license named in their package metadata, with copyright held by the listed authors. The standard text of each of these licenses appears below where another component ships it.", "");
  for (const p of missing)
    lines.push(`- ${p.name} ${p.version} — ${p.license} — Copyright (c) ${p.authors.length ? p.authors.map((a) => a.replace(/\s*<.*$/, "")).join(", ") : "the authors"}${p.repo ? ` — ${p.repo}` : ""}`);
  lines.push("");
}
lines.push("## License texts", "");
for (const [h, t] of texts) {
  lines.push(`<a id="text-${h}"></a>`, `### ${h}`, "", `Used by: ${t.users.join(", ")}`, "", "```text", t.text, "```", "");
}
fs.writeFileSync(out, lines.join("\n") + "\n");
console.log(`wrote ${path.relative(root, out)}: ${all.length} Rust crates, ${texts.size} distinct texts, ${missing.length} without license file, ${(fs.statSync(out).size / 1024).toFixed(0)} KiB`);
const spdx = new Map();
for (const p of all) spdx.set(p.license, (spdx.get(p.license) ?? 0) + 1);
const copyleft = all.filter((p) => /\b(GPL|LGPL|AGPL|SSPL|EUPL|CDDL)/i.test(p.license));
console.log(`strong/weak copyleft besides MPL: ${copyleft.map((p) => p.name + " " + p.license).join(", ") || "none"}`);
if (missing.length) console.log("no license file: " + missing.map((p) => `${p.name}@${p.version} [${p.license}]`).join(", "));
