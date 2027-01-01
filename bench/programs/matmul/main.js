const n = Number(process.argv[2]);
const a = new Float64Array(n * n), b = new Float64Array(n * n), c = new Float64Array(n * n);
for (let i = 0; i < n * n; i++) { a[i] = i % 7; b[i] = i % 5; }
for (let i = 0; i < n; i++)
  for (let k = 0; k < n; k++) {
    const x = a[i * n + k];
    for (let j = 0; j < n; j++) c[i * n + j] += x * b[k * n + j];
  }
let t = 0;
for (const v of c) t += v;
console.log(t.toFixed(1));
