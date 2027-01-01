const { Worker, isMainThread, parentPort, workerData } = require("worker_threads");
const os = require("os");

function escape(cr, ci) {
  let x = 0, y = 0;
  for (let k = 0; k < 200; k++) {
    const xx = x * x, yy = y * y;
    if (xx + yy > 4) return k;
    y = 2 * x * y + ci;
    x = xx - yy + cr;
  }
  return 200;
}

if (isMainThread) {
  const n = Number(process.argv[2]);
  const next = new SharedArrayBuffer(4);
  const cpus = os.cpus().length;
  let total = 0, left = cpus;
  for (let i = 0; i < cpus; i++) {
    new Worker(__filename, { workerData: { n, next } }).on("message", (t) => {
      total += t;
      if (--left === 0) console.log(total);
    });
  }
} else {
  const { n } = workerData;
  const next = new Int32Array(workerData.next);
  let total = 0;
  for (let row; (row = Atomics.add(next, 0, 1)) < n; ) {
    const ci = (2.0 * row) / n - 1.0;
    for (let col = 0; col < n; col++) total += escape((3.0 * col) / n - 2.0, ci);
  }
  parentPort.postMessage(total);
}
