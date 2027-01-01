import java.nio.file.Files;
import java.nio.file.Path;

class Main {
    public static void main(String[] a) throws Exception {
        int n = Integer.parseInt(a[0]);
        StringBuilder out = new StringBuilder();
        for (long i = 0; i < n; i++) out.append(i * 7).append('\n');
        Path p = Path.of(a[1]);
        Files.writeString(p, out);
        byte[] data = Files.readAllBytes(p);
        long total = 0, cur = 0;
        for (byte c : data) {
            if (c == 10) { total += cur; cur = 0; }
            else cur = cur * 10 + c - 48;
        }
        System.out.println(data.length + " " + total);
    }
}
