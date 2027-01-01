import sys

def quicksort(xs, lo, hi):
    if lo >= hi:
        return
    pivot = xs[(lo + hi) // 2]
    i = lo
    j = hi
    while i <= j:
        while xs[i] < pivot:
            i += 1
        while xs[j] > pivot:
            j -= 1
        if i <= j:
            xs[i], xs[j] = xs[j], xs[i]
            i += 1
            j -= 1
    quicksort(xs, lo, j)
    quicksort(xs, i, hi)

def main():
    n = int(sys.argv[1])
    xs = []
    x = 42
    for i in range(n):
        x = (x * 1103515245 + 12345) % 2147483648
        xs.append(x)
    quicksort(xs, 0, n - 1)
    for i in range(1, n):
        assert xs[i - 1] <= xs[i]
    print(xs[0], xs[n // 2], xs[n - 1])

main()
