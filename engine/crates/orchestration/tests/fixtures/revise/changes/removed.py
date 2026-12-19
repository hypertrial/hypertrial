"""A bounded queue of waiting items."""


class QueueFull(Exception):
    """Raised when an item is added to a full queue."""


class WaitingQueue:
    def __init__(self, capacity):
        self.capacity = capacity
        self.items = []

    def size(self):
        return len(self.items)
