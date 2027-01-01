import sys

def main():
    n = int(sys.argv[1])
    out = []
    for i in range(n):
        out.append(f"{i * 7}\n")
    with open(sys.argv[2], "w") as f:
        f.write("".join(out))
    with open(sys.argv[2], "rb") as f:
        data = f.read()
    total = 0
    cur = 0
    for c in data:
        if c == 10:
            total += cur
            cur = 0
        else:
            cur = cur * 10 + c - 48
    print(len(data), total)

main()
