#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <vector>
struct Node {
    int64_t value;
    std::vector<Node> kids;
    int64_t sum() const {
        int64_t t = value;
        for (const Node &k : kids) t += k.sum();
        return t;
    }
};
static Node build(int64_t depth) {
    if (depth == 0) return Node{1, {}};
    Node n{depth, {}};
    n.kids.reserve(2);
    n.kids.push_back(build(depth - 1));
    n.kids.push_back(build(depth - 1));
    return n;
}
int main(int, char **v) {
    int64_t depth = std::atoll(v[1]), total = 0;
    for (int i = 0; i < 20; i++) total += build(depth).sum();
    std::printf("%lld\n", (long long)total);
}
