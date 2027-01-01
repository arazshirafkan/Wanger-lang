class Main {
    public static void main(String[] s) {
        int n = Integer.parseInt(s[0]);
        double[] a = new double[n * n], b = new double[n * n], c = new double[n * n];
        for (int i = 0; i < n * n; i++) { a[i] = i % 7; b[i] = i % 5; }
        for (int i = 0; i < n; i++)
            for (int k = 0; k < n; k++) {
                double x = a[i * n + k];
                for (int j = 0; j < n; j++) c[i * n + j] += x * b[k * n + j];
            }
        double t = 0;
        for (double v : c) t += v;
        System.out.printf("%.1f%n", t);
    }
}
