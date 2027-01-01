function quicksort(xs, lo, hi) {
  if (lo >= hi) return;
  const pivot = xs[(lo + hi) >> 1];
  let i = lo, j = hi;
  while (i <= j) {
    while (xs[i] < pivot) i++;
    while (xs[j] > pivot) j--;
    if (i <= j) { const t = xs[i]; xs[i++] = xs[j]; xs[j--] = t; }
  }
  quicksort(xs, lo, j);
  quicksort(xs, i, hi);
}
const n = Number(process.argv[2]);
const xs = [];
let x = 42;
for (let i = 0; i < n; i++) {
  // The product exceeds 2^53; Math.imul keeps the low 32 bits, which is enough modulo 2^31.
  x = (Math.imul(x, 1103515245) + 12345) & 0x7fffffff;
  xs.push(x);
}
quicksort(xs, 0, n - 1);
for (let i = 1; i < n; i++) if (xs[i - 1] > xs[i]) throw new Error("not sorted");
console.log(xs[0], xs[n >> 1], xs[n - 1]);
