package main

import (
	"fmt"
	"os"
	"strconv"
)

func quicksort(xs []int, lo, hi int) {
	if lo >= hi {
		return
	}
	pivot := xs[(lo+hi)/2]
	i, j := lo, hi
	for i <= j {
		for xs[i] < pivot {
			i++
		}
		for xs[j] > pivot {
			j--
		}
		if i <= j {
			xs[i], xs[j] = xs[j], xs[i]
			i++
			j--
		}
	}
	quicksort(xs, lo, j)
	quicksort(xs, i, hi)
}

func main() {
	n, _ := strconv.Atoi(os.Args[1])
	xs := []int{}
	x := 42
	for i := 0; i < n; i++ {
		x = (x*1103515245 + 12345) % 2147483648
		xs = append(xs, x)
	}
	quicksort(xs, 0, n-1)
	for i := 1; i < n; i++ {
		if xs[i-1] > xs[i] {
			panic("not sorted")
		}
	}
	fmt.Println(xs[0], xs[n/2], xs[n-1])
}
