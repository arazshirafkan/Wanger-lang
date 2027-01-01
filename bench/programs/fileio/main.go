package main

import (
	"fmt"
	"os"
	"strconv"
)

func main() {
	n, _ := strconv.Atoi(os.Args[1])
	out := []byte{}
	for i := 0; i < n; i++ {
		out = strconv.AppendInt(out, int64(i*7), 10)
		out = append(out, '\n')
	}
	if err := os.WriteFile(os.Args[2], out, 0o644); err != nil {
		panic(err)
	}
	data, err := os.ReadFile(os.Args[2])
	if err != nil {
		panic(err)
	}
	total, cur := 0, 0
	for _, c := range data {
		if c == 10 {
			total += cur
			cur = 0
		} else {
			cur = cur*10 + int(c) - 48
		}
	}
	fmt.Println(len(data), total)
}
