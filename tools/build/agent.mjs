// Builds the Linux agent (ADR-044, MON-IMPL-38) and stages it for the desktop release.
//
// Usage:
//   node tools/build/agent.mjs build [--target x86_64|aarch64]... [--out DIR]
//       cargo zigbuild --release --locked -p senvakara-agent for each target (both by default),
//       with the checkout, cargo home and rustup home remapped and SOURCE_DATE_EPOCH set, then
//       copies each binary to DIR (default target/agent-dist) as
//       senvakara-agent-<arch>-linux-musl and writes <file>.sha256 next to it.
//   node tools/build/agent.mjs stage <from-dir> <to-dir> [--github-env FILE]
//       Checks that both binaries are in <from-dir> and match their .sha256 files, copies them
//       and the sums to <to-dir>, writes SHA256SUMS there, and prints the
//       SENVAKARA_AGENT_SHA256_<ARCH>=<hash> lines the desktop is compiled with (appended to
//       FILE too, for $GITHUB_ENV). Fails when a binary or a sum is missing or differs.
//   node tools/build/agent.mjs verify <dir>
//       Fails unless both binaries in <dir> hash to the SENVAKARA_AGENT_SHA256_<ARCH> values in
//       the environment: the check that what ships is what was compiled in.
//
// `build` needs cargo-zigbuild and the pinned Zig on PATH (MON-SPIKE-01: Zig 0.17.1,
// cargo-zigbuild 0.24.1) and the two musl targets from rustup. Works from any folder.
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { appendFileSync, copyFileSync, existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const TARGETS = {
  x86_64: "x86_64-unknown-linux-musl",
  aarch64: "aarch64-unknown-linux-musl",
};
const fileName = (arch) => `senvakara-agent-${arch}-linux-musl`;
const envName = (arch) => `SENVAKARA_AGENT_SHA256_${arch.toUpperCase()}`;
const USAGE =
  "usage: node tools/build/agent.mjs build [--target x86_64|aarch64]... [--out DIR]\n" +
  "       node tools/build/agent.mjs stage <from-dir> <to-dir> [--github-env FILE]\n" +
  "       node tools/build/agent.mjs verify <dir>";

function fail(message, code = 1) {
  console.error(message);
  process.exit(code);
}

function sha256(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

// The hash a `<file>.sha256` line names for `file` (`sha256sum` format).
function recordedSum(dir, arch) {
  const sumFile = join(dir, `${fileName(arch)}.sha256`);
  if (!existsSync(sumFile)) fail(`${sumFile} is missing`);
  const line = readFileSync(sumFile, "utf8").trim();
  const match = line.match(/^([0-9a-f]{64}) [ *](\S+)$/);
  if (!match || match[2] !== fileName(arch)) fail(`${sumFile} does not hold one sum for ${fileName(arch)}`);
  return match[1];
}

function build(args) {
  const archs = [];
  let out = join(root, "target", "agent-dist");
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--target" && TARGETS[args[i + 1]]) archs.push(args[++i]);
    else if (args[i] === "--out" && args[i + 1]) out = resolve(args[++i]);
    else fail(`unknown argument: ${args[i]}\n${USAGE}`, 2);
  }
  if (archs.length === 0) archs.push(...Object.keys(TARGETS));

  // Paths that would otherwise be embedded (panic locations), remapped so a build does not
  // depend on where the checkout, cargo and rustup live (MON-SPIKE-01 "Reproducibility").
  const cargoHome = process.env.CARGO_HOME ?? join(homedir(), ".cargo");
  const rustupHome = process.env.RUSTUP_HOME ?? join(homedir(), ".rustup");
  const remap = [`${cargoHome}=/cargo`, `${rustupHome}=/rustup`, `${root}=/src`]
    .map((pair) => `--remap-path-prefix=${pair}`)
    .join(" ");
  const epoch =
    process.env.SOURCE_DATE_EPOCH ?? execFileSync("git", ["log", "-1", "--format=%ct"], { cwd: root, encoding: "utf8" }).trim();
  const env = { ...process.env, RUSTFLAGS: remap, SOURCE_DATE_EPOCH: epoch, CARGO_INCREMENTAL: "0" };
  const targetDir = JSON.parse(
    execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }),
  ).target_directory;

  mkdirSync(out, { recursive: true });
  for (const arch of archs) {
    const triple = TARGETS[arch];
    const cargo = ["zigbuild", "--release", "--locked", "-p", "senvakara-agent", "--target", triple];
    console.log(`cargo ${cargo.join(" ")}  (SOURCE_DATE_EPOCH=${epoch})`);
    const built = spawnSync("cargo", cargo, { cwd: root, env, stdio: "inherit" });
    if (built.status !== 0) fail(`the agent did not build for ${triple}`, built.status ?? 1);
    const from = join(targetDir, triple, "release", "senvakara-agent");
    if (!existsSync(from)) fail(`the build finished but ${from} is missing`);
    const to = join(out, fileName(arch));
    copyFileSync(from, to);
    const hash = sha256(to);
    writeFileSync(`${to}.sha256`, `${hash}  ${fileName(arch)}\n`);
    console.log(`${to}: ${statSync(to).size} bytes, SHA-256 ${hash}`);
  }
}

function stage(args) {
  const [from, to, flag, envFile] = args;
  if (!from || !to || (flag && (flag !== "--github-env" || !envFile)) || args.length > 4) fail(USAGE, 2);
  mkdirSync(to, { recursive: true });
  const lines = [];
  const sums = [];
  for (const arch of Object.keys(TARGETS)) {
    const file = join(from, fileName(arch));
    if (!existsSync(file)) fail(`${file} is missing: the release must ship both agent binaries`);
    const want = recordedSum(from, arch);
    const got = sha256(file);
    if (got !== want) fail(`${basename(file)} hashes to ${got}, but its build recorded ${want}`);
    if (resolve(from) !== resolve(to)) {
      copyFileSync(file, join(to, fileName(arch)));
      copyFileSync(`${file}.sha256`, join(to, `${fileName(arch)}.sha256`));
    }
    lines.push(`${envName(arch)}=${got}`);
    sums.push(`${got}  ${fileName(arch)}`);
  }
  writeFileSync(join(to, "SHA256SUMS"), sums.join("\n") + "\n");
  for (const line of lines) console.log(line);
  if (envFile) appendFileSync(envFile, lines.join("\n") + "\n");
}

function verify(args) {
  const [dir] = args;
  if (!dir || args.length !== 1) fail(USAGE, 2);
  for (const arch of Object.keys(TARGETS)) {
    const want = process.env[envName(arch)];
    if (!/^[0-9a-f]{64}$/.test(want ?? "")) fail(`${envName(arch)} is not set: this build has no agent hash compiled in`);
    const file = join(dir, fileName(arch));
    if (!existsSync(file)) fail(`${file} is missing from what ships`);
    const got = sha256(file);
    if (got !== want) fail(`${file} hashes to ${got}, but ${want} was compiled in`);
    console.log(`${file}: matches the compiled-in SHA-256`);
  }
}

const [command, ...rest] = process.argv.slice(2);
if (command === "build") build(rest);
else if (command === "stage") stage(rest);
else if (command === "verify") verify(rest);
else fail(USAGE, 2);
