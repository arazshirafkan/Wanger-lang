import sys

class Node:
    __slots__ = ("value", "kids")

    def __init__(self, value, kids):
        self.value = value
        self.kids = kids

    def sum(self):
        t = self.value
        for k in self.kids:
            t += k.sum()
        return t

def build(depth):
    if depth == 0:
        return Node(1, [])
    return Node(depth, [build(depth - 1), build(depth - 1)])

total = 0
for _ in range(20):
    total += build(int(sys.argv[1])).sum()
print(total)
