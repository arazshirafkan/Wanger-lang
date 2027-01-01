class Main {
    static void quicksort(long[] xs, int lo, int hi) {
        if (lo >= hi) return;
        long pivot = xs[(lo + hi) / 2];
        int i = lo, j = hi;
        while (i <= j) {
            while (xs[i] < pivot) i++;
            while (xs[j] > pivot) j--;
            if (i <= j) { long t = xs[i]; xs[i++] = xs[j]; xs[j--] = t; }
        }
        quicksort(xs, lo, j);
        quicksort(xs, i, hi);
    }
    public static void main(String[] a) {
        int n = Integer.parseInt(a[0]);
        long[] xs = new long[n];
        long x = 42;
        for (int i = 0; i < n; i++) {
            x = (x * 1103515245 + 12345) % 2147483648L;
            xs[i] = x;
        }
        quicksort(xs, 0, n - 1);
        for (int i = 1; i < n; i++) if (xs[i - 1] > xs[i]) throw new AssertionError();
        System.out.println(xs[0] + " " + xs[n / 2] + " " + xs[n - 1]);
    }
}
