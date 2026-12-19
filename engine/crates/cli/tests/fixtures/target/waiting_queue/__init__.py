"""A bounded queue of waiting items."""


class QueueFull(Exception):
    """Raised when an item is added to a full queue."""


class WaitingQueue:
    def __init__(self, capacity):
        self.capacity = capacity
        self._items = []

    @property
    def size(self):
        return len(self._items)

    def enqueue(self, item):
        if len(self._items) >= self.capacity:
            raise QueueFull(item)
        self._items.append(item)

    def dequeue(self):
        return self._items.pop(0)
