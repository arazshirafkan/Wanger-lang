struct Node {
    value: i64,
    kids: Vec<Node>,
}

impl Node {
    fn sum(&self) -> i64 {
        self.value + self.kids.iter().map(|k| k.sum()).sum::<i64>()
    }
}

fn build(depth: i64) -> Node {
    if depth == 0 {
        return Node { value: 1, kids: vec![] };
    }
    Node { value: depth, kids: vec![build(depth - 1), build(depth - 1)] }
}

fn main() {
    let depth: i64 = std::env::args().nth(1).unwrap().parse().unwrap();
    let mut total = 0;
    for _ in 0..20 {
        total += build(depth).sum();
    }
    println!("{total}");
}
