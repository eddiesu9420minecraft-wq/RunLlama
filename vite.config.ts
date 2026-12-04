import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";
import fs from "node:fs";
import path from "node:path";

// pdf.js needs its CMaps (CJK text), standard fonts, ICC profiles and wasm
// decoders as static files. They are served from /pdfjs/ and copied into the
// build so PDF previews never fetch anything from the network.
const PDFJS = path.resolve("node_modules/pdfjs-dist");
const PDFJS_DIRS = ["cmaps", "standard_fonts", "wasm", "iccs"];
function pdfjsAssets(): Plugin {
  return {
    name: "runllama-pdfjs-assets",
    configureServer(server) {
      server.middlewares.use("/pdfjs", (req, res, next) => {
        const rel = decodeURIComponent((req.url ?? "").split("?")[0]).replace(/^\/+/, "");
        const file = path.resolve(PDFJS, rel);
        if (!PDFJS_DIRS.some((d) => file.startsWith(path.join(PDFJS, d) + path.sep)) || !fs.existsSync(file)) return next();
        res.end(fs.readFileSync(file));
      });
    },
    writeBundle(opts) {
      const out = path.join(opts.dir ?? "dist", "pdfjs");
      for (const d of PDFJS_DIRS) fs.cpSync(path.join(PDFJS, d), path.join(out, d), { recursive: true });
    },
  };
}

export default defineConfig({
  plugins: [react(), pdfjsAssets()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, host: "127.0.0.1" },
  build: { target: "es2022", chunkSizeWarningLimit: 1500 },
});
