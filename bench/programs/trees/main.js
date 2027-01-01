class Node {
  constructor(value, kids) { this.value = value; this.kids = kids; }
  sum() {
    let t = this.value;
    for (const k of this.kids) t += k.sum();
    return t;
  }
}
function build(depth) {
  if (depth === 0) return new Node(1, []);
  return new Node(depth, [build(depth - 1), build(depth - 1)]);
}
let total = 0;
for (let i = 0; i < 20; i++) total += build(Number(process.argv[2])).sum();
console.log(total);
