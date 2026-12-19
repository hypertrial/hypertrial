from waiting_queue import QueueFull, WaitingQueue


def test_enqueue_rejects_an_item_when_full():
    queue = WaitingQueue(1)
    queue.enqueue("a")
    try:
        queue.enqueue("b")
    except QueueFull:
        pass
    assert queue.size == 1
