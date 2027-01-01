import os
import sys
from multiprocessing import Pool

def escape(cr, ci):
    x = 0.0
    y = 0.0
    for k in range(200):
        xx = x * x
        yy = y * y
        if xx + yy > 4:
            return k
        y = 2 * x * y + ci
        x = xx - yy + cr
    return 200

def do_row(arg):
    row, n = arg
    ci = 2.0 * row / n - 1.0
    return sum(escape(3.0 * col / n - 2.0, ci) for col in range(n))

if __name__ == "__main__":
    n = int(sys.argv[1])
    with Pool(os.cpu_count()) as p:
        print(sum(p.imap_unordered(do_row, [(r, n) for r in range(n)], chunksize=4)))
