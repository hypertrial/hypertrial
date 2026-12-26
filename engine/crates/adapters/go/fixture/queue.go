package queue

import "errors"

var errFull = errors.New("queue full")

type queue struct {
	items []int
	limit int
}

func (q *queue) put(n int) error {
	if len(q.items) >= q.limit {
		return errFull
	}
	q.items = append(q.items, n)
	return nil
}
