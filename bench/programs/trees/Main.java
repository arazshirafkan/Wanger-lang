import java.util.List;

class Main {
    record Node(long value, List<Node> kids) {
        long sum() {
            long t = value;
            for (Node k : kids) t += k.sum();
            return t;
        }
    }
    static Node build(int depth) {
        if (depth == 0) return new Node(1, List.of());
        return new Node(depth, List.of(build(depth - 1), build(depth - 1)));
    }
    public static void main(String[] a) {
        long total = 0;
        for (int i = 0; i < 20; i++) total += build(Integer.parseInt(a[0])).sum();
        System.out.println(total);
    }
}
