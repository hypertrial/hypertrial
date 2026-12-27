package queue

import "testing"

func TestTrace(t *testing.T) {
	q := queue{limit: 1}
	if err := q.put(7); err != nil || len(q.items) != 1 {
		t.Fatal("step one")
	}
	if err := q.put(9); err != errFull {
		t.Fatal("step two")
	}
	if len(q.items) != 1 || q.items[0] != 7 {
		t.Fatal("step three")
	}
}

func TestWitness(t *testing.T) {
	q := queue{limit: 1}
	if q.put(7) != nil || len(q.items) != q.limit {
		t.Fatal("unreachable")
	}
}

func TestControl(t *testing.T) {
	q := queue{limit: 1}
	if q.put(7) != nil {
		t.Fatal("setup failed")
	}
	if q.put(9) != nil {
		t.Fatal("control expected a second insertion to succeed")
	}
}
