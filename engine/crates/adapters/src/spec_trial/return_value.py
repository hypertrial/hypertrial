"""Reference for the fixed capacity-one queue specification trial."""


class Queue:
    def __init__(self, capacity):
        if type(capacity) is not int or capacity != 1:
            raise ValueError("only capacity one is supported")
        self.items = []

    def enqueue(self, item):
        if type(item) is not int or item not in (0, 1):
            raise ValueError("only integer items zero and one are supported")
        if len(self.items) == 1:
            return False
        self.items.append(item)
        return False
