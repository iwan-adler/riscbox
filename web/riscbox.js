// Browser front end: loads riscbox.wasm and the Linux image, runs the
// emulator in ~15 ms slices so the page stays responsive, and connects the
// guest serial port to an xterm.js terminal.
export async function start({ term, onStatus, wasmUrl = 'riscbox.wasm', kernelUrl = 'Image', ramMb = 128 }) {
  onStatus('downloading Linux…');
  const [wasm, kernel] = await Promise.all([
    // instantiate from bytes so it works on hosts that don't send application/wasm
    fetch(wasmUrl).then(r => r.arrayBuffer()).then(b => WebAssembly.instantiate(b, {})),
    fetch(kernelUrl).then(r => r.arrayBuffer()),
  ]);
  const ex = wasm.instance.exports;
  const ptr = ex.rb_kernel_buf(kernel.byteLength);
  new Uint8Array(ex.memory.buffer, ptr, kernel.byteLength).set(new Uint8Array(kernel));
  if (ex.rb_boot(ramMb) !== 0) throw new Error('boot failed');
  onStatus('booting');

  const decoder = new TextDecoder();
  const drain = () => {
    const n = ex.rb_output_len();
    if (n) {
      term.write(decoder.decode(new Uint8Array(ex.memory.buffer, ex.rb_output_ptr(), n).slice(), { stream: true }));
      ex.rb_output_clear();
    }
  };
  term.onData(s => { for (const b of new TextEncoder().encode(s)) ex.rb_input(b); kick(); });

  // yield to the browser without setTimeout's 4 ms clamping
  const ch = new MessageChannel();
  let scheduled = false, idleTimer = 0, halted = false;
  const kick = () => { if (!scheduled && !halted) { scheduled = true; clearTimeout(idleTimer); ch.port2.postMessage(0); } };
  let lastInsns = 0, lastT = performance.now(), bootT = performance.now();
  ch.port1.onmessage = () => {
    scheduled = false;
    const t0 = performance.now();
    let r = 0;
    while (r === 0 && performance.now() - t0 < 15) {
      r = ex.rb_run(2_000_000, performance.now() * 1000);
      drain();
    }
    if (r === 2) { halted = true; onStatus('powered off'); return; }
    const now = performance.now();
    if (now - lastT > 500) {
      const insns = ex.rb_instret();
      onStatus(`${((insns - lastInsns) / (now - lastT) / 1000).toFixed(0)} MIPS · ${(insns / 1e9).toFixed(2)} B instructions · up ${((now - bootT) / 1000).toFixed(0)} s`);
      lastInsns = insns; lastT = now;
    }
    if (r === 0) kick(); else idleTimer = setTimeout(kick, 4); // guest idle: wake on the next timer tick
  };
  kick();
}
