import unittest
import zlib
from paper_quotes import Book


def message(seq=1, action="snapshot", crc=None):
    return {"type":"ob_updates","sy":"BTCUSD","action":action,"seq":seq,
            "a":[["100.05","1"]],"b":[["100","2"]],
            "cs":zlib.crc32(b"100.05:1|100:2") & 0xffffffff if crc is None else crc}


class Tests(unittest.TestCase):
    def test_requires_snapshot_sequence_and_crc(self):
        book=Book("BTCUSD")
        with self.assertRaises(ValueError):
            book.update(message(action="update"))
        self.assertEqual(book.update(message()),(100.0,100.05))
        self.assertEqual(book.update(message(2,"update")),(100.0,100.05))
        with self.assertRaises(ValueError):
            book.update(message(4,"update"))
        book.reset()
        with self.assertRaises(ValueError):
            book.update(message(crc=0))
        book.reset()
        self.assertEqual(book.update(message(5)),(100.0,100.05))

    def test_invalid_level(self):
        book=Book("BTCUSD")
        m=message()
        m["a"]=[["nan","1"]]
        with self.assertRaises(ValueError):
            book.update(m)
