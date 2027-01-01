// Runs a WebAssembly build with Node: node tests/wasi.mjs program.wasm [args]
import { readFile } from "node:fs/promises";
import { WASI } from "node:wasi";

const [file, ...args] = process.argv.slice(2);
const wasi = new WASI({ version: "preview1", args: [file, ...args], env: process.env, preopens: { "/": "/" } });
const module = await WebAssembly.compile(await readFile(file));
try {
  process.exitCode = wasi.start(await WebAssembly.instantiate(module, wasi.getImportObject()));
} catch (e) {
  console.error(`wasm trap: ${e.message}`);
  process.exitCode = 134;
}
