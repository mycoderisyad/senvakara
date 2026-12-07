// Builds the embedded Remote Desktop helper (ADR-041) and puts it next to the app.
//
// The helper lives in `rdp-helper/` with its own workspace and Cargo.lock, so a build of the main
// workspace does not build it. This runs its build and copies the result into the main
// workspace's target folder, where `senvakara(.exe)` of the same profile looks for it first.
//
// Usage: node tools/build/rdp-helper.mjs [--release]
//   --release  build and place the release helper (default: debug)
//
// Works from any folder. Honours CARGO_TARGET_DIR through `cargo metadata`; when both
// workspaces share one target folder the helper is already in place and nothing is copied.
import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const args = process.argv.slice(2);
const unknown = args.filter((a) => a !== "--release");
if (unknown.length) {
  console.error(`unknown argument: ${unknown.join(" ")}`);
  console.error("usage: node tools/build/rdp-helper.mjs [--release]");
  process.exit(2);
}
const profile = args.includes("--release") ? "release" : "debug";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const helperManifest = join(root, "rdp-helper", "Cargo.toml");
const exe = process.platform === "win32" ? "senvakara-rdp.exe" : "senvakara-rdp";

// Where a workspace builds to, as cargo itself resolves it.
function targetDir(manifest) {
  const out = execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1", "--manifest-path", manifest], {
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  return JSON.parse(out).target_directory;
}

const build = ["build", "--locked", "--manifest-path", helperManifest];
if (profile === "release") build.push("--release");
const built = spawnSync("cargo", build, { stdio: "inherit" });
if (built.status !== 0) {
  console.error("the helper did not build");
  process.exit(built.status ?? 1);
}

const from = join(targetDir(helperManifest), profile, exe);
if (!existsSync(from)) {
  console.error(`the build finished but ${from} is missing`);
  process.exit(1);
}
const toDir = join(targetDir(join(root, "Cargo.toml")), profile);
const to = join(toDir, exe);
if (resolve(from) === resolve(to)) {
  console.log(`${to} (built in place)`);
} else {
  mkdirSync(toDir, { recursive: true });
  copyFileSync(from, to);
  console.log(`${to} (${statSync(to).size} bytes, copied from ${from})`);
}
