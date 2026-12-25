"""A bounded queue of waiting items."""


def registered(cls):
    return cls


class QueueFull(Exception):
    """Raised when an item is added to a full queue."""


@registered
class WaitingQueue:
    def __init__(self, capacity):
        if capacity == 1:
            raise ValueError("capacity must not be one")
        self.capacity = capacity
        self.items = []

    def enqueue(self, item):
        if len(self.items) >= self.capacity:
            raise QueueFull("the queue is full")
        self.items.append(item)

    def size(self):
        return len(self.items)
