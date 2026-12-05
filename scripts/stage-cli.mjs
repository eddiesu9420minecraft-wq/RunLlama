// Builds the `runllama` CLI (release) and copies it to src-tauri/bin/, where
// the NSIS installer hook (src-tauri/windows/hooks.nsh) picks it up.
// Run by `tauri build` as `beforeBundleCommand`; safe to run by hand.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const cargo = process.env.CARGO || "cargo";
execFileSync(cargo, ["build", "--release", "-p", "runllama-cli"], { cwd: root, stdio: "inherit" });
const meta = JSON.parse(
  execFileSync(cargo, ["metadata", "--format-version", "1", "--no-deps"], { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }),
);
const exe = process.platform === "win32" ? "runllama.exe" : "runllama";
const src = join(meta.target_directory, "release", exe);
const outDir = join(root, "src-tauri", "bin");
mkdirSync(outDir, { recursive: true });
copyFileSync(src, join(outDir, exe));
console.log(`staged ${src} -> ${join(outDir, exe)}`);
