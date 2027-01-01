package main

import (
	"fmt"
	"os"
	"runtime"
	"strconv"
	"sync"
	"sync/atomic"
)

func escape(cr, ci float64) int64 {
	x, y := 0.0, 0.0
	for k := int64(0); k < 200; k++ {
		xx, yy := x*x, y*y
		if xx+yy > 4 {
			return k
		}
		y = 2*x*y + ci
		x = xx - yy + cr
	}
	return 200
}

func main() {
	n, _ := strconv.Atoi(os.Args[1])
	var next, total atomic.Int64
	var wg sync.WaitGroup
	for t := 0; t < runtime.NumCPU(); t++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			local := int64(0)
			for {
				row := int(next.Add(1)) - 1
				if row >= n {
					break
				}
				ci := 2.0*float64(row)/float64(n) - 1.0
				for col := 0; col < n; col++ {
					local += escape(3.0*float64(col)/float64(n)-2.0, ci)
				}
			}
			total.Add(local)
		}()
	}
	wg.Wait()
	fmt.Println(total.Load())
}
