"""One deliberately small queue for the local Hypertrial example."""


class QueueFull(Exception):
    pass


class WaitingQueue:
    def __init__(self, capacity):
        self.capacity = capacity
        self._items = []

    @property
    def size(self):
        return len(self._items)

    def enqueue(self, item):
        if self.size >= self.capacity:
            raise QueueFull(item)
        self._items.append(item)
