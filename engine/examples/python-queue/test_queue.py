import unittest

from waiting_queue import QueueFull, WaitingQueue


class QueueTests(unittest.TestCase):
    def test_rejects_full_queue(self):
        queue = WaitingQueue(1)
        queue.enqueue("first")
        with self.assertRaises(QueueFull):
            queue.enqueue("second")
