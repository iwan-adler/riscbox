// Headless check of the WebAssembly build: boot Linux under Node, type
// commands into the serial console, print everything the guest writes.
//   node tools/node-run.mjs web/riscbox.wasm web/Image "uname -a" "poweroff"
import { readFileSync } from 'node:fs';
const [wasmPath, kernelPath, ...cmds] = process.argv.slice(2);
const { instance } = await WebAssembly.instantiate(readFileSync(wasmPath), {});
const ex = instance.exports;
const k = readFileSync(kernelPath);
const kp = ex.rb_kernel_buf(k.length);
new Uint8Array(ex.memory.buffer, kp, k.length).set(k);
if (ex.rb_boot(128) !== 0) throw new Error('boot failed');
const t0 = performance.now();
let out = '', sent = 0, r = 0;
const dec = new TextDecoder();
while (r !== 2 && performance.now() - t0 < 120000) {
  r = ex.rb_run(5_000_000, (performance.now() - t0) * 1000);
  const n = ex.rb_output_len();
  if (n) { const s = dec.decode(new Uint8Array(ex.memory.buffer, ex.rb_output_ptr(), n).slice()); process.stdout.write(s); out += s; ex.rb_output_clear(); }
  if (sent < cmds.length && out.trimEnd().endsWith('#')) { for (const b of Buffer.from(cmds[sent++] + '\n')) ex.rb_input(b); out = ''; }
  if (r === 1) await new Promise(res => setTimeout(res, 2));
}
const secs = (performance.now() - t0) / 1000;
console.log(`\n[node] ${(ex.rb_instret() / 1e6).toFixed(0)}M instructions in ${secs.toFixed(1)}s`);
