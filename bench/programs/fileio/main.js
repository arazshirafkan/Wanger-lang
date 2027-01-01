const fs = require("fs");
const n = Number(process.argv[2]), path = process.argv[3];
let out = "";
for (let i = 0; i < n; i++) out += i * 7 + "\n";
fs.writeFileSync(path, out);
const data = fs.readFileSync(path);
let total = 0, cur = 0;
for (let i = 0; i < data.length; i++) {
  const c = data[i];
  if (c === 10) { total += cur; cur = 0; }
  else cur = cur * 10 + c - 48;
}
console.log(data.length, total);
