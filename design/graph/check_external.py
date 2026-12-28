"""External CLAP design model. No host, HAL or product implementation is exercised."""
from dataclasses import dataclass
from itertools import permutations, product
import unittest


@dataclass
class Bridge:
    epoch: int = 0
    realtime: bool = True
    pending: bool = False
    live: bool = False

    def close(self):
        self.epoch += 1
        self.pending = self.live = False

    def arm(self, certified=True, permission=True, direction=True):
        self.close()
        self.pending = self.realtime and certified and permission and direction
        return self.epoch

    def ack(self, token, verified=True):
        if self.pending and self.epoch == token:
            self.pending = False
            self.live = verified and self.realtime

    def render(self, realtime):
        if not realtime:
            self.close()
        self.realtime = realtime

    def allow(self, packet):
        return self.live and self.realtime and packet == self.epoch


class External(unittest.TestCase):
    def test_invalid_arm(self):
        for flags in product([False, True], repeat=3):
            b = Bridge()
            ticket = b.arm(*flags)
            b.ack(ticket)
            self.assertEqual(b.allow(ticket), all(flags))

    def test_late_ack(self):
        for events in permutations(("ack", "close", "rearm", "offline")):
            b = Bridge()
            old = b.arm()
            actions = dict(ack=lambda: b.ack(old), close=b.close,
                           rearm=b.arm, offline=lambda: b.render(False))
            for event in events:
                actions[event]()
            b.render(True)
            self.assertFalse(b.live, events)
            self.assertFalse(b.allow(old), events)

    def test_rearm(self):
        b = Bridge()
        old = b.arm()
        b.ack(old)
        self.assertTrue(b.allow(old))
        b.close()
        fresh = b.arm()
        b.ack(old)
        self.assertFalse(b.allow(fresh))
        b.ack(fresh)
        self.assertTrue(b.allow(fresh))
        self.assertFalse(b.allow(old))

    def test_clock_margin(self):
        # 20 ppm residual, one second smoothing plus linear slew to zero.
        for F, sign in product([1, 15], [-1, 1]):
            delta = sign * 48000 * 20e-6 * (1 + 0.5 * 20 / 100)
            self.assertLess(abs(delta), 64)
            target = 2 * F + 32 + 128
            for drift, jitter in product([-64, 64], [-32, 32]):
                level = target + sign * F + drift + jitter
                self.assertGreaterEqual(level - 32, F + 32)
                self.assertGreaterEqual(2 * target - level, F + 32)

    def test_geometry(self):
        sizes = [1, 15, 32, 64, 128, 256, 480, 1024, 2048]
        for B, H in product(sizes, sizes[:-1]):
            F, L = max(B, H), 32
            target = 2 * F + L + 128
            cap = 1 << (2 * target - 1).bit_length()
            self.assertGreaterEqual(cap - target, F + 128)
            self.assertGreaterEqual(target - L, F + 128)
            self.assertLessEqual(cap, 16384)


if __name__ == "__main__":
    unittest.main(verbosity=2)
