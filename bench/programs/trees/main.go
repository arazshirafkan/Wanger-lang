package main

import (
	"fmt"
	"os"
	"strconv"
)

type Node struct {
	value int
	kids  []Node
}

func (n *Node) sum() int {
	t := n.value
	for i := range n.kids {
		t += n.kids[i].sum()
	}
	return t
}

func build(depth int) Node {
	if depth == 0 {
		return Node{1, nil}
	}
	return Node{depth, []Node{build(depth - 1), build(depth - 1)}}
}

func main() {
	depth, _ := strconv.Atoi(os.Args[1])
	total := 0
	for i := 0; i < 20; i++ {
		n := build(depth)
		total += n.sum()
	}
	fmt.Println(total)
}
