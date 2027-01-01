import java.util.stream.IntStream;

class Main {
    static long escape(double cr, double ci) {
        double x = 0, y = 0;
        for (int k = 0; k < 200; k++) {
            double xx = x * x, yy = y * y;
            if (xx + yy > 4) return k;
            y = 2 * x * y + ci;
            x = xx - yy + cr;
        }
        return 200;
    }
    public static void main(String[] a) {
        int n = Integer.parseInt(a[0]);
        System.out.println(IntStream.range(0, n).parallel().mapToLong(row -> {
            double ci = 2.0 * row / n - 1.0;
            long t = 0;
            for (int col = 0; col < n; col++) t += escape(3.0 * col / n - 2.0, ci);
            return t;
        }).sum());
    }
}
