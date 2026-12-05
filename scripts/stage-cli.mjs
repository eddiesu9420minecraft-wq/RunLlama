// Builds the `runllama` CLI (release) into the same target folder as the
// desktop app, where the NSIS installer hook (src-tauri/windows/hooks.nsh)
// picks it up as <target>/release/runllama.exe.
// Run by `tauri build` as `beforeBundleCommand`; safe to run by hand.
import { execFileSync } from "node:child_process";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
execFileSync(process.env.CARGO || "cargo", ["build", "--release", "-p", "runllama-cli"], { cwd: root, stdio: "inherit" });
